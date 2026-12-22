//! Just enough shell syntax to find where each command starts.
//!
//! Anything this does not understand gives `None`, and the caller then leaves
//! the text alone.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start: usize,
    /// The word with its quotes removed. `$(...)` and `$x` stay as written.
    pub text: String,
}

/// One command with its arguments. Redirections are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simple {
    pub words: Vec<Word>,
    /// Which outermost statement this belongs to.
    pub statement: usize,
    /// Started with `&`, so the script does not wait for it.
    pub background: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Script {
    pub commands: Vec<Simple>,
    /// Statements that contain a pipe, so parts of them run side by side.
    pub piped: Vec<usize>,
    /// Files this text writes itself, as in `cat > file <<EOF`.
    pub written: Vec<Written>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Written {
    /// The file name as it appears in the text, without quotes.
    pub path: String,
    pub text: String,
}

/// A here-document whose text starts on the next line.
struct Pending {
    end: String,
    strip_tabs: bool,
    /// Quoted end words keep the text exactly as written.
    literal: bool,
    path: Option<String>,
}

/// Words that come before a command without being one.
const PREFIXES: [&str; 11] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "{", "time", "-p",
];
const OPENERS: [&str; 6] = ["if", "while", "until", "for", "select", "{"];
const CLOSERS: [&str; 3] = ["fi", "done", "}"];

struct Parser<'a> {
    text: &'a str,
    at: usize,
    script: Script,
    words: Vec<Word>,
    statement: usize,
    depth: usize,
    pending: Vec<Pending>,
    /// Where the current command sends its output.
    output: Option<String>,
}

pub fn parse(text: &str) -> Option<Script> {
    let mut parser = Parser {
        text,
        at: 0,
        script: Script::default(),
        words: Vec::new(),
        statement: 0,
        depth: 0,
        pending: Vec::new(),
        output: None,
    };
    parser.run()?;
    Some(parser.script)
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.text[self.at..].starts_with(prefix)
    }

    fn bump(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.at += next.len_utf8();
        Some(next)
    }

    fn run(&mut self) -> Option<()> {
        while let Some(next) = self.peek() {
            match next {
                '\n' => {
                    self.at += 1;
                    self.end_statement();
                    self.skip_here_documents()?;
                }
                ' ' | '\t' | '\r' => self.at += 1,
                '\\' if self.starts_with("\\\n") => self.at += 2,
                '#' => {
                    let rest = &self.text[self.at..];
                    self.at += rest.find('\n').unwrap_or(rest.len());
                }
                ';' => {
                    self.at += 1;
                    self.end_statement();
                }
                '&' if self.starts_with("&>") => {
                    self.at += 1;
                    self.redirect()?;
                }
                '&' => {
                    if self.starts_with("&&") {
                        self.at += 2;
                    } else {
                        self.at += 1;
                        self.end_command();
                        self.mark_background();
                    }
                    self.end_statement();
                }
                '|' if self.starts_with("||") => {
                    self.at += 2;
                    self.end_statement();
                }
                '|' => {
                    self.at += if self.starts_with("|&") { 2 } else { 1 };
                    self.end_command();
                    self.script.piped.push(self.statement);
                }
                '(' => {
                    self.at += 1;
                    self.end_command();
                    self.depth += 1;
                }
                ')' => {
                    self.at += 1;
                    self.end_command();
                    self.depth = self.depth.checked_sub(1)?;
                }
                '<' | '>' if !self.text[self.at + 1..].starts_with('(') => self.redirect()?,
                _ => self.word()?,
            }
        }
        self.end_statement();
        (self.depth == 0 && self.pending.is_empty()).then_some(())
    }

    fn word(&mut self) -> Option<()> {
        let start = self.at;
        let text = self.read_word()?;
        // The `2` of `2>&1` belongs to the redirection.
        if text.bytes().all(|b| b.is_ascii_digit()) && matches!(self.peek(), Some('<' | '>')) {
            return Some(());
        }
        if self.words.is_empty() {
            // Its patterns end in `)`, which this parser would misread.
            if text == "case" {
                return None;
            }
            if OPENERS.contains(&text.as_str()) {
                self.depth += 1;
            }
            if CLOSERS.contains(&text.as_str()) {
                self.depth = self.depth.checked_sub(1)?;
            }
            if PREFIXES.contains(&text.as_str()) {
                return Some(());
            }
        }
        self.words.push(Word { start, text });
        Some(())
    }

    fn read_word(&mut self) -> Option<String> {
        let mut text = String::new();
        while let Some(next) = self.peek() {
            match next {
                '<' | '>' if self.text[self.at + 1..].starts_with('(') => {
                    let start = self.at;
                    self.at += 2;
                    self.skip_until(')')?;
                    text.push_str(&self.text[start..self.at]);
                }
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                '\'' => {
                    self.at += 1;
                    let end = self.text[self.at..].find('\'')?;
                    text.push_str(&self.text[self.at..self.at + end]);
                    self.at += end + 1;
                }
                '"' => {
                    self.at += 1;
                    self.double_quoted(&mut text)?;
                }
                '\\' => {
                    self.at += 1;
                    match self.bump()? {
                        '\n' => {}
                        escaped => text.push(escaped),
                    }
                }
                '$' | '`' => self.expansion(&mut text)?,
                _ => {
                    self.at += next.len_utf8();
                    text.push(next);
                }
            }
        }
        Some(text)
    }

    fn double_quoted(&mut self, text: &mut String) -> Option<()> {
        loop {
            match self.peek()? {
                '"' => {
                    self.at += 1;
                    return Some(());
                }
                '\\' => {
                    self.at += 1;
                    match self.bump()? {
                        '\n' => {}
                        escaped @ ('"' | '\\' | '$' | '`') => text.push(escaped),
                        other => text.extend(['\\', other]),
                    }
                }
                '$' | '`' => self.expansion(text)?,
                next => {
                    self.at += next.len_utf8();
                    text.push(next);
                }
            }
        }
    }

    /// Copies `$x`, `${x}`, `$(command)` or `` `command` `` as written.
    fn expansion(&mut self, text: &mut String) -> Option<()> {
        let start = self.at;
        if self.starts_with("$(") {
            self.at += 2;
            self.skip_until(')')?;
        } else if self.starts_with("${") {
            self.at += 2;
            self.skip_until('}')?;
        } else if self.starts_with("`") {
            self.at += 1;
            while self.peek()? != '`' {
                if self.bump()? == '\\' {
                    self.bump()?;
                }
            }
            self.at += 1;
        } else {
            self.at += 1;
        }
        text.push_str(&self.text[start..self.at]);
        Some(())
    }

    /// Moves past the matching close, stepping over quotes and nesting.
    fn skip_until(&mut self, close: char) -> Option<()> {
        loop {
            match self.peek()? {
                next if next == close => {
                    self.at += 1;
                    return Some(());
                }
                '(' => {
                    self.at += 1;
                    self.skip_until(')')?;
                }
                '\'' | '"' | '\\' | '$' | '`' => {
                    let before = self.at;
                    self.quoted_piece()?;
                    debug_assert!(self.at > before);
                }
                // Text here may hold unmatched quotes or brackets.
                '<' if self.starts_with("<<<") => self.at += 3,
                '<' if self.starts_with("<<") => return None,
                _ => {
                    self.bump()?;
                }
            }
        }
    }

    fn quoted_piece(&mut self) -> Option<()> {
        let mut ignored = String::new();
        match self.peek()? {
            '\'' => {
                self.at += 1;
                self.at += self.text[self.at..].find('\'')? + 1;
                Some(())
            }
            '"' => {
                self.at += 1;
                self.double_quoted(&mut ignored)
            }
            '\\' => {
                self.at += 1;
                self.bump().map(|_| ())
            }
            _ => self.expansion(&mut ignored),
        }
    }

    fn redirect(&mut self) -> Option<()> {
        let here = self.starts_with("<<") && !self.starts_with("<<<");
        let writes = self.starts_with(">") && !self.starts_with(">&");
        if here {
            self.at += 2;
        } else {
            while matches!(self.peek(), Some('<' | '>' | '&' | '|')) {
                self.at += 1;
            }
        }
        let strip_tabs = here && self.starts_with("-");
        if strip_tabs {
            self.at += 1;
        }
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.at += 1;
        }
        let literal = matches!(self.peek(), Some('\'' | '"' | '\\'));
        let target = self.read_word()?;
        if here {
            self.pending.push(Pending {
                end: target,
                strip_tabs,
                literal,
                path: None,
            });
        } else if writes {
            self.output = Some(target);
        }
        Some(())
    }

    fn skip_here_documents(&mut self) -> Option<()> {
        for document in std::mem::take(&mut self.pending) {
            let mut text = String::new();
            loop {
                let rest = &self.text[self.at..];
                if rest.is_empty() {
                    return None;
                }
                let line = rest.split('\n').next().unwrap_or(rest);
                self.at = (self.at + line.len() + 1).min(self.text.len());
                let line = if document.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if line == document.end {
                    break;
                }
                text.push_str(line);
                text.push('\n');
            }
            if let Some(path) = document.path {
                if !document.literal {
                    text = text.replace("\\$", "$").replace("\\`", "`");
                }
                self.script.written.push(Written { path, text });
            }
        }
        Some(())
    }

    fn end_command(&mut self) {
        if let Some(output) = self.output.take()
            && let Some(document) = self.pending.last_mut()
        {
            document.path.get_or_insert(output);
        }
        if !self.words.is_empty() {
            self.script.commands.push(Simple {
                words: std::mem::take(&mut self.words),
                statement: self.statement,
                background: false,
            });
        }
    }

    fn mark_background(&mut self) {
        // Inside a group, only the last command is known to be affected.
        let whole_statement = self.depth == 0;
        for (index, command) in self.script.commands.iter_mut().rev().enumerate() {
            if command.statement != self.statement || (index > 0 && !whole_statement) {
                break;
            }
            command.background = true;
        }
    }

    fn end_statement(&mut self) {
        self.end_command();
        if self.depth == 0 {
            self.statement += 1;
        }
    }
}
