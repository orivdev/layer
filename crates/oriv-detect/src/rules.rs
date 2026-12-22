//! Which programs count as heavy.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Uses much of the machine and then ends. Holds a name to show.
    Heavy(String),
    /// Runs until stopped, such as a dev server. It must never hold a place.
    LongLived,
    Other,
}

/// Programs that run another program given in their arguments.
const RUNNERS: [&str; 20] = [
    "corepack",
    "env",
    "nice",
    "ionice",
    "timeout",
    "gtimeout",
    "nohup",
    "caffeinate",
    "taskpolicy",
    "stdbuf",
    "arch",
    "xcrun",
    "npx",
    "bunx",
    "node",
    "python",
    "python3",
    "uv",
    "poetry",
    "bundle",
];

/// Judges a command from its words, starting with the program.
pub fn classify(words: &[&str]) -> Kind {
    let Some((program, args)) = words.split_first() else {
        return Kind::Other;
    };
    let program = program.rsplit('/').next().unwrap_or(program);
    if RUNNERS.contains(&program) {
        return classify_inner(program, args);
    }
    let action = plain(args).next();
    let has = |wanted: &[&str]| args.iter().any(|arg| wanted.contains(arg));
    let named = |name: &str| Kind::Heavy(format!("{program} {name}"));
    let one_of = |heavy: &[&str]| match action {
        Some(action) if heavy.contains(&action) => named(action),
        _ => Kind::Other,
    };
    if has(&["--watch", "--watch=true", "--watchAll", "--ui"]) {
        return Kind::LongLived;
    }

    match program {
        "xcodebuild" => {
            let asks_only = args.iter().any(|arg| {
                arg.starts_with("-show")
                    || ["-version", "-list", "-help", "-exportArchive"].contains(arg)
            });
            if args.is_empty() || asks_only || args == ["clean"] {
                Kind::Other
            } else if has(&["test", "test-without-building"]) {
                named("test")
            } else {
                named("build")
            }
        }
        "swift" if has(&["--show-bin-path", "--version"]) => Kind::Other,
        "swift" => one_of(&["build", "test"]),
        "cargo" => match args
            .iter()
            .find(|arg| !is_option(arg) && !arg.starts_with('+'))
        {
            Some(action)
                if [
                    "build", "b", "test", "t", "check", "c", "clippy", "bench", "doc", "nextest",
                ]
                .contains(action) =>
            {
                named(action)
            }
            _ => Kind::Other,
        },
        "go" => one_of(&["build", "test", "vet", "install"]),
        "ng" => match action {
            Some("serve" | "s") => Kind::LongLived,
            // Older versions keep watching unless told not to.
            Some("test") if !has(&["--no-watch", "--watch=false"]) => Kind::LongLived,
            _ => one_of(&["build", "b", "test"]),
        },
        "vite" | "next" | "webpack" | "astro" => match action {
            Some("build") => named("build"),
            None if program == "webpack" => Kind::Heavy(program.into()),
            _ => Kind::LongLived,
        },
        "vitest" | "jest" | "pytest" if action == Some("watch") || action == Some("dev") => {
            Kind::LongLived
        }
        "tsc" if has(&["-w"]) => Kind::LongLived,
        "tsc" | "vitest" | "jest" | "pytest" => {
            if has(&["--version", "-v", "--help", "--init"]) && args.len() == 1 {
                Kind::Other
            } else {
                Kind::Heavy(program.into())
            }
        }
        "playwright" | "turbo" | "flutter" | "dotnet" => one_of(&["test", "build", "publish"]),
        "gradle" | "gradlew" | "mvn" | "mvnw" => {
            let heavy = [
                "build", "test", "assemble", "check", "bundle", "verify", "package", "install",
            ];
            let found = args.iter().filter(|arg| !is_option(arg)).any(|arg| {
                let task = arg.rsplit(':').next().unwrap_or(arg);
                heavy.iter().any(|name| task.starts_with(name))
            });
            if found {
                Kind::Heavy(program.into())
            } else {
                Kind::Other
            }
        }
        "cmake" if has(&["--build"]) => named("build"),
        "ninja" => Kind::Heavy(program.into()),
        "make" | "gmake" | "just" => by_name(program, action),
        "docker" | "podman" => docker(program, args),
        "npm" | "pnpm" | "yarn" | "bun" => package_script(program, args),
        "tail" if has(&["-f", "-F"]) => Kind::LongLived,
        _ => Kind::Other,
    }
}

/// Looks past a runner and its options at the program it starts.
fn classify_inner(runner: &str, args: &[&str]) -> Kind {
    let rest = after_options(runner, args);
    if let ("python" | "python3", ["-m", module, more @ ..]) = (runner, rest) {
        return if ["pytest", "unittest"].contains(module) {
            Kind::Heavy((*module).into())
        } else {
            classify_inner("", more)
        };
    }
    if rest.is_empty() || rest.len() == args.len() && runner.is_empty() {
        return Kind::Other;
    }
    classify(rest)
}

/// The command that `nice`, `env` and other runners start in the end.
pub fn past_runners<'a, 'b>(mut words: &'a [&'b str]) -> &'a [&'b str] {
    while let Some((program, args)) = words.split_first() {
        let program = program.rsplit('/').next().unwrap_or(program);
        if !RUNNERS.contains(&program) {
            break;
        }
        words = after_options(program, args);
    }
    words
}

fn after_options<'a, 'b>(runner: &str, args: &'a [&'b str]) -> &'a [&'b str] {
    let mut rest = args;
    while let Some((first, more)) = rest.split_first() {
        match (runner, *first, more.split_first()) {
            ("python" | "python3", "-m", Some(_)) => break,
            ("uv" | "poetry", "run", _) | ("bundle", "exec", _) => rest = more,
            // `-n 10` and `-s TERM`: the value goes with the option.
            (
                "nice" | "timeout" | "gtimeout" | "ionice" | "xcrun" | "caffeinate" | "taskpolicy",
                option,
                Some((_, more)),
            ) if ["-n", "-s", "-k", "-c", "-t", "--sdk", "-sdk"].contains(&option) => {
                rest = more;
            }
            (_, word, _)
                if is_option(word)
                    || word.contains('=')
                    || word.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                rest = more;
            }
            _ => break,
        }
    }
    rest
}

fn docker(program: &str, args: &[&str]) -> Kind {
    let words: Vec<&str> = args.iter().filter(|arg| !is_option(arg)).copied().collect();
    let has = |wanted: &str| words.contains(&wanted);
    match words.first() {
        Some(&"build") => Kind::Heavy(format!("{program} build")),
        Some(&"buildx") if has("build") || has("bake") => Kind::Heavy(format!("{program} build")),
        Some(&"compose") if has("up") => {
            if !args.contains(&"-d") && !args.contains(&"--detach") {
                Kind::LongLived
            } else if args.contains(&"--build") {
                Kind::Heavy(format!("{program} compose up"))
            } else {
                Kind::Other
            }
        }
        Some(&"compose") if has("build") => Kind::Heavy(format!("{program} compose build")),
        _ => Kind::Other,
    }
}

fn package_script(program: &str, args: &[&str]) -> Kind {
    let mut words = plain(args);
    match words.next() {
        Some("test" | "t") => Kind::Heavy(format!("{program} test")),
        Some("start") => Kind::LongLived,
        Some("run" | "run-script") => by_name(program, words.next()),
        Some("exec" | "dlx" | "x") => {
            // The options here belong to the inner command.
            let exec = args
                .iter()
                .position(|arg| ["exec", "dlx", "x"].contains(arg));
            let rest = &args[exec.map_or(args.len(), |at| at + 1)..];
            let start = rest.iter().position(|arg| !is_option(arg));
            classify(&rest[start.unwrap_or(rest.len())..])
        }
        // `npm build` is not a thing, but `yarn build` runs the script.
        script if program != "npm" => by_name(program, script),
        _ => Kind::Other,
    }
}

/// Judges a script or `make` target by its name, such as `build:web`.
fn by_name(program: &str, name: Option<&str>) -> Kind {
    let Some(name) = name else {
        return Kind::Other;
    };
    let parts: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let has = |wanted: &[&str]| parts.iter().any(|part| wanted.contains(part));
    if has(&["start", "serve", "server", "watch", "up"]) || name == "dev" {
        Kind::LongLived
    } else if has(&[
        "build",
        "test",
        "tests",
        "e2e",
        "typecheck",
        "bench",
        "archive",
    ]) {
        Kind::Heavy(format!("{program} {name}"))
    } else {
        Kind::Other
    }
}

/// The arguments that are neither options nor the value of a known option,
/// such as the `web` of `pnpm --filter web build`.
fn plain<'a>(args: &[&'a str]) -> impl Iterator<Item = &'a str> {
    const TAKES_VALUE: [&str; 7] = [
        "--filter",
        "-F",
        "-C",
        "--dir",
        "--cwd",
        "--prefix",
        "--workspace",
    ];
    let mut value_next = false;
    args.iter().copied().filter(move |arg| {
        let is_value = std::mem::replace(&mut value_next, TAKES_VALUE.contains(arg));
        !is_value && !is_option(arg)
    })
}

fn is_option(word: &str) -> bool {
    word.starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(line: &str) -> Kind {
        classify(&line.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn heavy_commands() {
        for (line, name) in [
            (
                "xcodebuild -scheme App -configuration Debug build",
                "xcodebuild build",
            ),
            ("xcodebuild -scheme App test", "xcodebuild test"),
            ("xcodebuild -scheme App", "xcodebuild build"),
            (
                "xcrun --sdk iphoneos xcodebuild -scheme App build",
                "xcodebuild build",
            ),
            ("swift test --package-path Packages/Kit", "swift test"),
            ("cargo +nightly clippy --workspace", "cargo clippy"),
            ("go test ./...", "go test"),
            ("timeout 600 go test ./...", "go test"),
            ("timeout -k 5 600 go test ./...", "go test"),
            ("nice -n 10 cargo build", "cargo build"),
            ("env CI=1 npm test", "npm test"),
            ("npx -y tsc --noEmit", "tsc"),
            ("npx ng test --no-watch", "ng test"),
            ("node /p/node_modules/.bin/tsc --noEmit", "tsc"),
            ("npm run build:web -- --configuration x", "npm build:web"),
            ("yarn build", "yarn build"),
            ("pnpm exec vitest run", "vitest"),
            ("corepack pnpm exec ng test --watch=false", "ng test"),
            ("corepack pnpm build", "pnpm build"),
            ("pnpm --filter web build", "pnpm build"),
            ("npm --prefix web run build", "npm build"),
            ("make -C api test", "make test"),
            ("go -C api test ./...", "go test"),
            ("python3 -m pytest tests", "pytest"),
            ("uv run pytest", "pytest"),
            ("./gradlew :app:assembleDebug", "gradlew"),
            ("make api-test", "make api-test"),
            ("docker compose -f x.yml build api", "docker compose build"),
            ("docker compose up -d --build", "docker compose up"),
            ("docker build -t x .", "docker build"),
        ] {
            assert_eq!(kind(line), Kind::Heavy(name.into()), "{line}");
        }
    }

    #[test]
    fn long_lived_commands_are_never_heavy() {
        for line in [
            "npm start",
            "npm run dev",
            "npm run test:watch",
            "npm test -- --watch",
            "ng serve",
            "ng test",
            "vite",
            "docker compose up",
            "make dev",
            "npx vitest --ui",
            "tsc -w",
        ] {
            assert_eq!(kind(line), Kind::LongLived, "{line}");
        }
    }

    #[test]
    fn light_commands() {
        for line in [
            "",
            "git status",
            "xcodebuild -version",
            "xcodebuild -showBuildSettings -scheme App",
            "xcodebuild",
            "swift build --show-bin-path",
            "go env",
            "cargo metadata",
            "npm install",
            "npm run lint",
            "docker ps",
            "docker compose up -d",
            "docker exec db go test",
            "ssh host xcodebuild build",
            "node server.js",
            "python3 script.py build",
            "python3 -m http.server",
            "echo go test",
            "tsc --version",
        ] {
            assert_eq!(kind(line), Kind::Other, "{line}");
        }
    }
}
