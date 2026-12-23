//! Finds heavy commands in the shell text an agent is about to run.
//!
//! This is a helper, not a guard: whatever it cannot read, it leaves alone.

mod rules;
mod shell;

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub use rules::{Kind, classify};
use shell::{Simple, Written};

const SHELLS: [&str; 3] = ["sh", "bash", "zsh"];
const SCRIPT_LIMIT_BYTES: u64 = 256 * 1_024;
/// How far to follow scripts that call other scripts.
const MAX_DEPTH: usize = 3;

/// A heavy command inside a longer text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heavy {
    /// Where the command starts, after any `NAME=value` in front of it.
    pub at: usize,
    pub label: String,
}

/// Puts `prefix` in front of each heavy command. `None` means nothing changes.
pub fn rewrite(text: &str, folder: &Path, prefix: impl Fn(&str) -> String) -> Option<String> {
    let found = find(text, folder);
    if found.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() + found.len() * 64);
    let mut from = 0;
    for heavy in found {
        out.push_str(&text[from..heavy.at]);
        out.push_str(&prefix(&heavy.label));
        from = heavy.at;
    }
    out.push_str(&text[from..]);
    Some(out)
}

/// The heavy commands in `text`, in order.
pub fn find(text: &str, folder: &Path) -> Vec<Heavy> {
    let mut found: Vec<Heavy> = Vec::new();
    let mut piped_statement = None;
    let start = Place {
        folder: Some(folder.to_path_buf()),
        values: HashMap::new(),
    };
    for judged in judge(text, start, 0) {
        let Kind::Heavy(label) = judged.kind else {
            continue;
        };
        // Both sides of a pipe run at once. If each waited for its own place,
        // the first could block forever on output the second is not yet reading.
        if judged.in_pipe && piped_statement.replace(judged.statement) == Some(judged.statement) {
            continue;
        }
        found.push(Heavy {
            at: judged.at,
            label,
        });
    }
    found
}

/// What is known about where a command runs.
#[derive(Default)]
struct Place {
    /// `None` once a `cd` goes somewhere we cannot know.
    folder: Option<PathBuf>,
    /// Plain values the text set itself, as in `S=/some/folder`.
    values: HashMap<String, String>,
}

struct Judged {
    at: usize,
    kind: Kind,
    statement: usize,
    in_pipe: bool,
    background: bool,
}

fn judge(text: &str, mut place: Place, depth: usize) -> Vec<Judged> {
    let Some(script) = shell::parse(text) else {
        return Vec::new();
    };
    let mut judged = Vec::new();
    for command in &script.commands {
        let Some((at, words)) = program_words(command) else {
            // Only `NAME=value`, so the value stays for later commands.
            for word in &command.words {
                place.remember(&word.text);
            }
            continue;
        };
        match words[0] {
            "cd" => {
                place.folder = place.change_folder(&words[1..]);
                continue;
            }
            "export" => {
                for word in &words[1..] {
                    place.remember(word);
                }
                continue;
            }
            // Its value is different each time round.
            "for" | "select" | "read" | "unset" => {
                for name in &words[1..] {
                    place.values.remove(*name);
                }
            }
            _ => {}
        }
        let mut kind = classify(&words);
        if kind == Kind::Other {
            kind = judge_script(&words, &place, &script.written, depth);
        }
        judged.push(Judged {
            at,
            kind,
            statement: command.statement,
            in_pipe: script.piped.contains(&command.statement),
            background: command.background,
        });
    }
    judged
}

/// Skips `NAME=value`, `exec` and `command` to reach the real program.
fn program_words(command: &Simple) -> Option<(usize, Vec<&str>)> {
    let mut words = command.words.as_slice();
    while let Some((first, rest)) = words.split_first() {
        let follows = rest.first().is_some_and(|next| !next.text.starts_with('-'));
        if is_assignment(&first.text)
            || (["exec", "command"].contains(&first.text.as_str()) && follows)
        {
            words = rest;
        } else {
            let texts = words.iter().map(|word| word.text.as_str()).collect();
            return Some((first.start, texts));
        }
    }
    None
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

impl Place {
    fn remember(&mut self, assignment: &str) {
        let Some((name, value)) = assignment.split_once('=') else {
            return;
        };
        match self.fill_in(value) {
            Some(value) if !value.is_empty() => {
                self.values.insert(name.into(), value);
            }
            _ => {
                self.values.remove(name);
            }
        }
    }

    /// Replaces `$NAME` and `${NAME}`. `None` if any part is not known.
    fn fill_in(&self, text: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(['$', '`']) {
            out.push_str(&rest[..at]);
            let after = rest[at..].strip_prefix('$')?;
            let (name, more) = if let Some(inner) = after.strip_prefix('{') {
                inner.split_once('}')?
            } else {
                let end = after
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(after.len());
                after.split_at(end)
            };
            match self.values.get(name) {
                Some(value) => out.push_str(value),
                None if name == "HOME" => out.push_str(&std::env::var("HOME").ok()?),
                None => return None,
            }
            rest = more;
        }
        out.push_str(rest);
        Some(out)
    }

    fn change_folder(&self, args: &[&str]) -> Option<PathBuf> {
        match args {
            [target] if !target.starts_with('-') => self.resolve(target),
            _ => None,
        }
    }

    /// The real path of a file name in the text, if it can be known.
    fn resolve(&self, name: &str) -> Option<PathBuf> {
        let name = self.fill_in(name)?;
        if let Some(rest) = name.strip_prefix('~') {
            let rest = rest.strip_prefix('/').or(rest.is_empty().then_some(""))?;
            return Some(PathBuf::from(std::env::var_os("HOME")?).join(rest));
        }
        if name.starts_with('/') {
            return Some(name.into());
        }
        Some(self.folder.as_ref()?.join(name))
    }
}

/// Looks inside `sh -c "..."` and shell scripts. The whole script gets one
/// place, unless it stays running at the end, as a dev server would.
fn judge_script(words: &[&str], place: &Place, written: &[Written], depth: usize) -> Kind {
    let words = rules::past_runners(words);
    if depth >= MAX_DEPTH || words.is_empty() {
        return Kind::Other;
    }
    let read = |path: &str, must_name_shell: bool| {
        let same =
            |file: &&Written| file.path.trim_start_matches("./") == path.trim_start_matches("./");
        // A script made earlier in this same text is not on disk yet.
        match written.iter().rev().find(same) {
            Some(file) => shell_script(&file.text, must_name_shell).then(|| file.text.clone()),
            None => read_script(&place.resolve(path)?, must_name_shell),
        }
    };
    let name = words[0].rsplit('/').next().unwrap_or(words[0]);
    let mut inside = Place {
        folder: place.folder.clone(),
        values: HashMap::new(),
    };
    let (text, label) = if SHELLS.contains(&name) {
        match shell_target(&words[1..]) {
            Some(Target::Text(text)) => {
                inside.values.clone_from(&place.values);
                (text.to_owned(), None)
            }
            Some(Target::File(path)) => match read(path, false) {
                Some(text) => (text, file_name(path)),
                None => return Kind::Other,
            },
            None => return Kind::Other,
        }
    } else if words[0].contains('/') {
        match read(words[0], true) {
            Some(text) => (text, file_name(words[0])),
            None => return Kind::Other,
        }
    } else {
        return Kind::Other;
    };

    let mut heavy = None;
    for command in judge(&text, inside, depth + 1) {
        match command.kind {
            Kind::LongLived if !command.background => return Kind::LongLived,
            Kind::Heavy(inner) => heavy = heavy.or(Some(inner)),
            _ => {}
        }
    }
    heavy.map_or(Kind::Other, |inner| Kind::Heavy(label.unwrap_or(inner)))
}

enum Target<'a> {
    Text(&'a str),
    File(&'a str),
}

/// What a shell was asked to run: `-c text`, or a file.
fn shell_target<'a>(args: &[&'a str]) -> Option<Target<'a>> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-') {
            None => return Some(Target::File(arg)),
            Some(long) if long.starts_with('-') => {}
            Some(flags) if flags.contains('c') => {
                return args.next().map(|text| Target::Text(text));
            }
            Some(flags) if flags.ends_with('o') => {
                args.next();
            }
            Some(_) => {}
        }
    }
    None
}

fn file_name(path: &str) -> Option<String> {
    path.rsplit('/').next().map(Into::into)
}

fn read_script(path: &Path, must_name_shell: bool) -> Option<String> {
    // Opening a pipe or device could block, so only look at plain files.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let file = fs::File::open(path).ok()?;
    file.take(SCRIPT_LIMIT_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    shell_script(&text, must_name_shell).then_some(text)
}

fn shell_script(text: &str, must_name_shell: bool) -> bool {
    let first = text.lines().next().unwrap_or_default();
    let names_shell = first.starts_with("#!")
        && first
            .split(['/', ' ', '!'])
            .any(|part| SHELLS.contains(&part));
    names_shell || !must_name_shell
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(text: &str) -> String {
        let nowhere = Path::new("/nonexistent");
        rewrite(text, nowhere, |_| "Q ".into()).unwrap_or_else(|| text.into())
    }

    #[test]
    fn marks_only_the_heavy_part() {
        for (before, after) in [
            ("go test ./...", "Q go test ./..."),
            (
                "cd backend && go test ./...",
                "cd backend && Q go test ./...",
            ),
            (
                "CI=1 A='b c' npm test; echo $?",
                "CI=1 A='b c' Q npm test; echo $?",
            ),
            (
                "xcodebuild -scheme App build 2>&1 | tee log | tail -5",
                "Q xcodebuild -scheme App build 2>&1 | tee log | tail -5",
            ),
            ("(cd x; swift build) &", "(cd x; Q swift build) &"),
            (
                "if ! go vet ./...; then echo no; fi",
                "if ! Q go vet ./...; then echo no; fi",
            ),
            ("time go test", "time Q go test"),
            ("exec cargo build", "exec Q cargo build"),
            (
                "go build ./... && go test ./...",
                "Q go build ./... && Q go test ./...",
            ),
            ("timeout 60 go test", "Q timeout 60 go test"),
            (
                "go test \\\n  ./... # go test",
                "Q go test \\\n  ./... # go test",
            ),
            ("bash -lc 'cd a && go test'", "Q bash -lc 'cd a && go test'"),
            (
                "(A=3 nice zsh -lc 'npx ng test --watch=false' > w 2>&1; echo $?) & wait",
                "(A=3 Q nice zsh -lc 'npx ng test --watch=false' > w 2>&1; echo $?) & wait",
            ),
            (
                "env A=1 nice -n 5 sh -c 'go test'",
                "Q env A=1 nice -n 5 sh -c 'go test'",
            ),
            (
                "taskpolicy -c utility zsh -lc 'go vet'",
                "Q taskpolicy -c utility zsh -lc 'go vet'",
            ),
            (
                "X=$(git rev-parse HEAD) go build",
                "X=$(git rev-parse HEAD) Q go build",
            ),
            ("echo é; go build", "echo é; Q go build"),
            (
                "cd \"$X\"; (zsh -lc 'npx ng build | tail') & wait",
                "cd \"$X\"; (Q zsh -lc 'npx ng build | tail') & wait",
            ),
            (
                "D=$(make -f - x <<<'x: ; @echo $(Y)'); A=\"$D\" go test -run '^(A|B)$'",
                "D=$(make -f - x <<<'x: ; @echo $(Y)'); A=\"$D\" Q go test -run '^(A|B)$'",
            ),
        ] {
            assert_eq!(changed(before), after);
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for text in [
            "",
            "git status",
            "echo 'go test ./...'",
            "echo \"run: go test\"",
            "git commit -m \"go build; npm test\"",
            "grep -r 'npm test' .",
            "cat > run.sh <<'EOF'\ngo test ./...\nEOF\nchmod +x run.sh",
            "ssh host 'go test ./...'",
            "command -v go",
            "npm start",
            "npm run dev &",
            "oriv-layer run -- go test ./...",
            "sh -c 'npm run build && npm start'",
            "nice sh -c 'npm run build && npm start'",
            "nice",
            "nice -n 5 sh",
            "env A=1",
            // Not understood, so not touched.
            "case $x in a) go test;; esac",
            "echo 'unfinished; go test",
            "cat <<EOF\ngo test",
            "go test )",
        ] {
            assert_eq!(changed(text), text);
        }
    }

    #[test]
    fn text_after_a_here_document_is_still_read() {
        let before = "cat > a <<-'EOF'\n\tdon't\n\tEOF\ngo test ./...";
        assert_eq!(changed(before), before.replace("go", "Q go"));
    }

    #[test]
    fn sees_a_script_that_the_same_text_writes() {
        for (before, run) in [
            (
                "cat > b/t.sh <<E\n#!/bin/bash\nx=\\$(date \"+%s\")\nxcodebuild test\nE\nchmod +x b/t.sh; ",
                "./b/t.sh a",
            ),
            ("cat <<'E' > \"$T/t.sh\"\ngo test\nE\n", "bash \"$T/t.sh\""),
        ] {
            assert_eq!(
                changed(&format!("{before}{run}")),
                format!("{before}Q {run}")
            );
        }
        let other =
            "cat > a.sh <<E\n#!/bin/sh\ngo test\nE\ncat > b.sh <<E\n#!/bin/sh\nls\nE\n./b.sh";
        assert_eq!(changed(other), other);
    }

    #[test]
    fn knows_where_home_is() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let here = Place {
            folder: Some("/here".into()),
            ..Place::default()
        };
        let lost = Place::default();
        assert_eq!(here.resolve("~/a b"), Some(home.join("a b")));
        assert_eq!(lost.resolve("$HOME/a"), Some(home.join("a")));
        assert_eq!(lost.resolve("${HOME}/a"), Some(home.join("a")));
        assert_eq!(lost.resolve("~"), Some(home));
        assert_eq!(lost.resolve("/a"), Some("/a".into()));
        assert_eq!(here.resolve("a"), Some("/here/a".into()));
        for unknown in ["~someone/a", "$X/a", "~/$X", "$(pwd)/a", "`pwd`", "/a/$1"] {
            assert_eq!(here.resolve(unknown), None, "{unknown}");
        }
        assert_eq!(lost.resolve("a"), None);
    }

    #[test]
    fn two_heavy_sides_of_a_pipe_share_one_place() {
        assert_eq!(changed("go build -x | go vet"), "Q go build -x | go vet");
        assert_eq!(
            changed("{ go build; } | { go vet; }; go test"),
            "{ Q go build; } | { go vet; }; Q go test"
        );
    }

    #[test]
    fn looks_inside_scripts() {
        let dir = std::env::temp_dir().join(format!("oriv-detect-{}", std::process::id()));
        fs::create_dir_all(dir.join("scripts")).unwrap();
        let write =
            |name: &str, text: &str| fs::write(dir.join("scripts").join(name), text).unwrap();
        write(
            "check.sh",
            "#!/bin/bash\nset -e\necho hi\nxcodebuild -scheme A test | tee x\n",
        );
        write("outer.sh", "#!/usr/bin/env bash\n./scripts/check.sh\n");
        write("loop.sh", "#!/bin/sh\n./scripts/loop.sh\n");
        write("dev.sh", "#!/bin/sh\nnpm run build\nnpm start\n");
        write("e2e.sh", "#!/bin/sh\nnpm start &\nnpx playwright test\n");
        write("tool.py", "#!/usr/bin/env python3\ngo test\n");
        let labels = |text: &str| -> Vec<String> {
            find(text, &dir)
                .into_iter()
                .map(|heavy| heavy.label)
                .collect()
        };
        assert_eq!(labels("./scripts/check.sh"), ["check.sh"]);
        assert_eq!(
            labels("cd scripts && bash -euo pipefail check.sh"),
            ["check.sh"]
        );
        assert_eq!(labels("./scripts/outer.sh"), ["outer.sh"]);
        assert_eq!(labels("./scripts/e2e.sh"), ["e2e.sh"]);
        let place = dir.display();
        for heavy in [
            format!("S={place}; cd $S/scripts; ./check.sh > $S/log 2>&1; echo exit $?"),
            format!("S='{place}'\nset -o pipefail\n\"${{S}}/scripts/check.sh\" a"),
            format!("A={place} B=$A/scripts && for c in x y; do echo $c; done && bash $B/check.sh"),
            format!("export S={place}; cd /elsewhere; cd \"$S\" && scripts/check.sh"),
            format!("S={place}; bash -c \"cd $S && scripts/check.sh\""),
        ] {
            let found = labels(&heavy);
            assert!(found.len() == 1, "{heavy}: {found:?}");
        }
        for unknown in [
            format!("S={place}; S=$(pwd); $S/scripts/check.sh"),
            format!("S={place} true; $S/scripts/check.sh"),
            format!("S={place}; for S in a b; do $S/scripts/check.sh; done"),
            format!("S={place}; ${{S:-x}}/scripts/check.sh"),
            format!("S={place}; $SS/scripts/check.sh"),
            format!("S=; cd {place}; $S/scripts/check.sh"),
        ] {
            assert!(labels(&unknown).is_empty(), "{unknown}");
        }
        for light in [
            "./scripts/loop.sh",
            "./scripts/dev.sh",
            "./scripts/tool.py",
            "cd /elsewhere && ./scripts/check.sh",
            "cd $HOME && ./scripts/check.sh",
        ] {
            assert!(labels(light).is_empty(), "{light}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
