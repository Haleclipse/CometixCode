//! Pipe-aware stdin redirect placement for Bash commands.
//!
//! Maps to: CC `utils/bash/bashPipeCommand.ts:10-280`.

fn single_quote_for_eval(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn quote_with_eval_stdin_redirect(command: &str) -> String {
    format!("{} < /dev/null", single_quote_for_eval(command))
}

/// Maps to: CC `bashPipeCommand.ts:247-249` `containsControlStructure`. A JS
/// regex run with `regress`, so `\b` is ASCII (`éfor` has a boundary before
/// `f`) and `\s` is JS whitespace (BOM in, NEL out); Rust `regex` would use
/// Unicode for both. Without the `u` flag JS matches code units, and no part
/// of the pattern can match half of a surrogate pair.
fn contains_control_structure(command: &str) -> bool {
    static CONTROL_STRUCTURE: std::sync::LazyLock<regress::Regex> =
        std::sync::LazyLock::new(|| {
            regress::Regex::new(r"\b(for|while|until|if|case|select)\s")
                .expect("valid Bash control-structure regex")
        });
    CONTROL_STRUCTURE.find(command).is_some()
}

fn join_continuation_lines(command: &str) -> String {
    let bytes = command.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            output.push(bytes[index]);
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'\\' {
            index += 1;
        }
        if bytes.get(index) == Some(&b'\n') && (index - start) % 2 == 1 {
            output.extend_from_slice(&bytes[start..index - 1]);
            index += 1;
        } else {
            output.extend_from_slice(&bytes[start..index]);
        }
    }
    String::from_utf8(output).unwrap_or_else(|_| command.to_string())
}

fn find_first_pipe_operator(parsed: &[super::shell_quote::ParseEntry]) -> Option<usize> {
    parsed.iter().position(
        |entry| matches!(entry, super::shell_quote::ParseEntry::Operator(operator) if operator == "|"),
    )
}

fn is_file_descriptor(value: &str) -> bool {
    matches!(value, "0" | "1" | "2")
}

fn is_environment_variable_assignment(value: &str) -> bool {
    let Some((name, _)) = value.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn build_command_parts(
    parsed: &[super::shell_quote::ParseEntry],
    start: usize,
    end: usize,
) -> Vec<String> {
    use super::shell_quote::ParseEntry;
    let mut parts = Vec::new();
    let mut seen_non_env_var = false;
    let mut index = start;
    while index < end {
        if let ParseEntry::String(descriptor) = &parsed[index] {
            if is_file_descriptor(descriptor) && index + 2 < end {
                if let (ParseEntry::Operator(operator), ParseEntry::String(target)) =
                    (&parsed[index + 1], &parsed[index + 2])
                {
                    if operator == ">&" && is_file_descriptor(target) {
                        parts.push(format!("{descriptor}>&{target}"));
                        index += 3;
                        continue;
                    }
                    if operator == ">" && target == "/dev/null" {
                        parts.push(format!("{descriptor}>/dev/null"));
                        index += 3;
                        continue;
                    }
                    if operator == ">" && target.strip_prefix('&').is_some_and(is_file_descriptor) {
                        parts.push(format!("{descriptor}>{target}"));
                        index += 3;
                        continue;
                    }
                }
            }
        }

        match &parsed[index] {
            ParseEntry::String(value) => {
                let is_env = !seen_non_env_var && is_environment_variable_assignment(value);
                if is_env {
                    let (name, value) = value.split_once('=').expect("assignment checked");
                    parts.push(format!("{name}={}", super::shell_quote::quote(&[value])));
                } else {
                    seen_non_env_var = true;
                    parts.push(super::shell_quote::quote(&[value]));
                }
            }
            ParseEntry::Glob(pattern) => parts.push(pattern.clone()),
            ParseEntry::Operator(operator) => {
                parts.push(operator.clone());
                if matches!(operator.as_str(), "&&" | "||" | ";") {
                    seen_non_env_var = false;
                }
            }
            ParseEntry::Comment(_) => {}
        }
        index += 1;
    }
    parts
}

/// Maps to CC `rearrangePipeCommand(command)`.
///
/// Maps to: CC `bashPipeCommand.ts:14-100`. The eligible simple pipeline is
/// rebuilt from shell-quote words, with `< /dev/null` before the first `|`;
/// every fallback is CC's `eval '<command>' < /dev/null`. One fallback is
/// Rust-only (DEVIATION(SECURITY)): a shell-quote comment that bash does not
/// read as one. The `$NAME` check (`:30`) has ASCII classes only, the same in
/// Rust `regex` as in JS.
pub fn rearrange_pipe_command(command: &str) -> String {
    if command.contains('`')
        || command.contains("$(")
        || regex::Regex::new(r"\$[A-Za-z_{]")
            .expect("valid variable regex")
            .is_match(command)
        || contains_control_structure(command)
    {
        return quote_with_eval_stdin_redirect(command);
    }

    let joined = join_continuation_lines(command);
    if joined.contains('\n') || super::shell_quote::has_shell_quote_single_quote_bug(&joined) {
        return quote_with_eval_stdin_redirect(command);
    }
    let Ok(parsed) = super::shell_quote::try_parse_shell_command(&joined, None) else {
        return quote_with_eval_stdin_redirect(command);
    };
    if super::shell_quote::has_malformed_tokens(&joined, &parsed) {
        return quote_with_eval_stdin_redirect(command);
    }
    // DEVIATION(SECURITY): shell-quote reads every unquoted `#` as a comment
    // to the end of the string and `buildCommandParts` drops it, while bash
    // starts a comment only at a word start. CC therefore rebuilds `echo x |
    // rm -rf a#b` as `echo x < /dev/null | rm -rf a` (Bun) and bash removes
    // `a` where the command said `a#b`. When the `#` is no comment in bash,
    // fall back to the whole-command eval, which runs the command as
    // written. The check reads the original command, not the joined one: a
    // backslash-newline inside the comment then leaves `#<comment>` short of
    // the end, which answers no, as bash ends a comment at the newline and
    // runs the next line (`echo x | grep a # c \<newline>rm -rf d`). A
    // comment bash reads the same way (`echo x | grep a # note`) keeps CC's
    // rebuild.
    if parsed.iter().any(|entry| {
        matches!(entry, super::shell_quote::ParseEntry::Comment(comment)
            if !super::shell_quote::shell_quote_comment_is_bash_comment(command, comment))
    }) {
        return quote_with_eval_stdin_redirect(command);
    }
    let Some(first_pipe_index) = find_first_pipe_operator(&parsed).filter(|index| *index > 0)
    else {
        return quote_with_eval_stdin_redirect(command);
    };
    let mut parts = build_command_parts(&parsed, 0, first_pipe_index);
    parts.push("< /dev/null".to_string());
    parts.extend(build_command_parts(&parsed, first_pipe_index, parsed.len()));
    single_quote_for_eval(&parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_pipe_places_redirect_after_first_command_like_official() {
        assert_eq!(
            rearrange_pipe_command("rg foo | wc -l"),
            "'rg foo < /dev/null | wc -l'"
        );
    }

    #[test]
    fn source_shaped_rebuild_matrix_matches_cc_2_1_88() {
        for (command, expected) in [
            ("FOO=bar env | cat", "'FOO=bar env < /dev/null | cat'"),
            ("echo *.rs | head", "'echo *.rs < /dev/null | head'"),
            ("cat file 2>&1 | head", "'cat file 2>&1 < /dev/null | head'"),
            (
                "cat file 2>/dev/null | head",
                "'cat file 2>/dev/null < /dev/null | head'",
            ),
            (
                "cat file 2> &1 | head",
                "'cat file 2 > & 1 < /dev/null | head'",
            ),
            (
                "echo \"a b\" | sed -n \"1p\"",
                "'echo '\"'\"'a b'\"'\"' < /dev/null | sed -n 1p'",
            ),
            ("echo café | head", "'echo café < /dev/null | head'"),
            ("echo 😀 | head", "'echo 😀 < /dev/null | head'"),
            ("echo $VALUE | cat", "'echo $VALUE | cat' < /dev/null"),
            ("echo x", "'echo x' < /dev/null"),
            (
                "echo x | cat && FOO=bar env | head",
                "'echo x < /dev/null | cat && FOO=bar env | head'",
            ),
            ("echo foo\\\nbar | cat", "'echo foobar < /dev/null | cat'"),
            (
                "echo \"unterminated | cat",
                "'echo \"unterminated | cat' < /dev/null",
            ),
            (
                "echo {\"hi\":\"hi;evil\"} | cat",
                "'echo \\{hi\\:hi\\;evil\\} < /dev/null | cat'",
            ),
            ("printf \"a|b\" | cat", "'printf a\\|b < /dev/null | cat'"),
            // shell-quote without an env expands `$?` to `''` (CC
            // `bashPipeCommand.ts:64` passes none; `$?` escapes the `$NAME`
            // check at `:30`).
            ("echo $? | cat", "'echo '\"'\"''\"'\"' < /dev/null | cat'"),
            // `containsControlStructure` (`:247-249`) is a JS regex: `\b` is
            // ASCII (`é` is no word character) and `\s` is JS whitespace (BOM
            // and NBSP in, NEL out).
            (
                "echo \u{e9}for x | rm -rf a#b",
                "'echo \u{e9}for x | rm -rf a#b' < /dev/null",
            ),
            (
                "echo \u{f1}while x | cat",
                "'echo \u{f1}while x | cat' < /dev/null",
            ),
            (
                "echo for\u{feff}x | grep a#b",
                "'echo for\u{feff}x | grep a#b' < /dev/null",
            ),
            (
                "echo case\u{a0}x | cat",
                "'echo case\u{a0}x | cat' < /dev/null",
            ),
            (
                "echo for\u{85}x | grep a",
                "'echo for\u{85}x < /dev/null | grep a'",
            ),
            ("echo _for x | cat", "'echo _for x < /dev/null | cat'"),
            ("echo 1if x | cat", "'echo 1if x < /dev/null | cat'"),
            ("echo if\tx | cat", "'echo if\tx | cat' < /dev/null"),
            ("echo -select x | cat", "'echo -select x | cat' < /dev/null"),
        ] {
            assert_eq!(
                rearrange_pipe_command(command),
                expected,
                "CC 2.1.88 bashPipeCommand differential for {command:?}"
            );
        }
    }

    /// Commands whose shell-quote comment bash does not read as one. CC
    /// (Bun, 2.1.88 `rearrangePipeCommand`) rebuilds them without the text
    /// after the `#`; Rust falls back to the whole-command eval.
    #[test]
    fn comment_bash_does_not_read_falls_back_to_whole_command_eval() {
        for (command, official, expected) in [
            (
                "echo x | rm -rf a#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a#b' < /dev/null",
            ),
            (
                "cat f | rm -rf a#b",
                "'cat f < /dev/null | rm -rf a'",
                "'cat f | rm -rf a#b' < /dev/null",
            ),
            (
                "ls | xargs rm a#b",
                "'ls < /dev/null | xargs rm a'",
                "'ls | xargs rm a#b' < /dev/null",
            ),
            // NEL is no `\s` for `containsControlStructure` (`:247-249`).
            (
                "echo for\u{85}x | rm -rf a#b",
                "'echo for\u{85}x < /dev/null | rm -rf a'",
                "'echo for\u{85}x | rm -rf a#b' < /dev/null",
            ),
            (
                "echo for\u{85}x | grep a#b",
                "'echo for\u{85}x < /dev/null | grep a'",
                "'echo for\u{85}x | grep a#b' < /dev/null",
            ),
            (
                "echo x | rm -rf a''#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a'\"'\"''\"'\"'#b' < /dev/null",
            ),
            (
                "echo x | rm -rf a\\ #b",
                "'echo x < /dev/null | rm -rf '\"'\"'a '\"'\"''",
                "'echo x | rm -rf a\\ #b' < /dev/null",
            ),
            (
                "echo x | rm -rf \"a \"#b",
                "'echo x < /dev/null | rm -rf '\"'\"'a '\"'\"''",
                "'echo x | rm -rf \"a \"#b' < /dev/null",
            ),
            // CR, NBSP and BOM are JS `\s`, which ends a shell-quote word;
            // bash reads them as word characters.
            (
                "echo x | rm -rf a\r#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a\r#b' < /dev/null",
            ),
            (
                "echo x | rm -rf a\u{a0}#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a\u{a0}#b' < /dev/null",
            ),
            (
                "echo x | rm -rf a\u{feff}#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a\u{feff}#b' < /dev/null",
            ),
            // The first `#` is mid-word, so the later comment changes nothing.
            (
                "echo x | rm -rf a#b # note",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a#b # note' < /dev/null",
            ),
            // `joinContinuationLines` joins `a` and `#b` into one word, as
            // bash does, but the parse is on the joined text.
            (
                "echo x | rm -rf a\\\n#b",
                "'echo x < /dev/null | rm -rf a'",
                "'echo x | rm -rf a\\\n#b' < /dev/null",
            ),
            // A backslash does not continue a comment: bash runs `rm -rf d`.
            (
                "echo x | grep a # c \\\nrm -rf d",
                "'echo x < /dev/null | grep a'",
                "'echo x | grep a # c \\\nrm -rf d' < /dev/null",
            ),
            // Arithmetic, and a zsh glob: the `#` is no comment there.
            (
                "echo x | (( 1 #b )) ; rm -rf c",
                "'echo x < /dev/null | ( ( 1'",
                "'echo x | (( 1 #b )) ; rm -rf c' < /dev/null",
            ),
            (
                "echo x | cat a (#b) ; rm -rf c",
                "'echo x < /dev/null | cat a ('",
                "'echo x | cat a (#b) ; rm -rf c' < /dev/null",
            ),
            // Bash reads this comment, but the word-start check answers no
            // after a backslash-newline; the eval runs the same command.
            (
                "echo x | grep a \\\n# note",
                "'echo x < /dev/null | grep a'",
                "'echo x | grep a \\\n# note' < /dev/null",
            ),
        ] {
            assert_ne!(official, expected, "{command:?}");
            assert_eq!(
                rearrange_pipe_command(command),
                expected,
                "Rust fallback for {command:?} (CC rebuilds {official:?})"
            );
        }
    }

    /// Comments bash reads as shell-quote does keep CC's rebuild (Bun, 2.1.88
    /// `rearrangePipeCommand`), as do the commands CC already sends to the
    /// whole-command eval.
    #[test]
    fn comment_bash_reads_keeps_official_rebuild() {
        for (command, expected) in [
            ("echo x | grep a # note", "'echo x < /dev/null | grep a'"),
            ("echo x | grep a #note", "'echo x < /dev/null | grep a'"),
            ("echo x | grep a;#note", "'echo x < /dev/null | grep a ;'"),
            (
                "echo x | grep a\\\n # note",
                "'echo x < /dev/null | grep a'",
            ),
            (
                "echo x | grep \"a\" # note",
                "'echo x < /dev/null | grep a'",
            ),
            ("echo x | grep 'a' # note", "'echo x < /dev/null | grep a'"),
            (
                "echo x | grep a 2>&1 # note",
                "'echo x < /dev/null | grep a 2>&1'",
            ),
            (
                "echo x | grep -c '#' # note",
                "'echo x < /dev/null | grep -c \\#'",
            ),
            (
                "echo x | grep $'a' # note",
                "'echo x < /dev/null | grep \\$a'",
            ),
            (
                "echo a | grep a > out # note",
                "'echo a < /dev/null | grep a > out'",
            ),
            // `$'…'` with `\'`: `hasShellQuoteSingleQuoteBug` (`:60`) already
            // falls back.
            (
                "echo x | grep $'a\\' #b' ; curl x",
                "'echo x | grep $'\"'\"'a\\'\"'\"' #b'\"'\"' ; curl x' < /dev/null",
            ),
        ] {
            assert_eq!(
                rearrange_pipe_command(command),
                expected,
                "CC 2.1.88 bashPipeCommand differential for {command:?}"
            );
        }
    }

    /// A scratch directory holding the given files (each containing its own
    /// name), removed on drop.
    #[cfg(unix)]
    struct Scratch(std::path::PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new(files: &[&str]) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cometix-bash-pipe-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&root).unwrap();
            for file in files {
                std::fs::write(root.join(file), file).unwrap();
            }
            Self(root)
        }

        /// `bash -c script` here, then the files left and their contents.
        fn run(&self, script: &str) -> (Vec<(String, String)>, String, String, Option<i32>) {
            let output = std::process::Command::new("bash")
                .args(["--norc", "--noprofile", "-c", script])
                .current_dir(&self.0)
                .stdin(std::process::Stdio::null())
                .output()
                .expect("bash runs");
            let mut files = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read_to_string(entry.path()).unwrap_or_default(),
                    )
                })
                .collect::<Vec<_>>();
            files.sort();
            (
                files,
                String::from_utf8_lossy(&output.stdout).into_owned(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
                output.status.code(),
            )
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Bash runs `eval <rearranged>` (as `bashProvider.ts` puts it in the
    /// command string) exactly as it runs the original command: the same
    /// files are left, with the same output and status.
    #[cfg(unix)]
    #[test]
    fn rearranged_command_runs_as_the_original_in_bash() {
        let cases: [(&str, &[&str]); 12] = [
            ("echo x | rm -rf a#b", &["a", "a#b"]),
            ("cat f | rm -rf a#b", &["f", "a", "a#b"]),
            ("ls | xargs rm a#b", &["a", "a#b"]),
            ("echo for\u{85}x | rm -rf a#b", &["a", "a#b"]),
            ("echo x | rm -rf a''#b", &["a", "a#b"]),
            ("echo x | rm -rf a\r#b", &["a", "a\r#b"]),
            ("echo x | rm -rf a\u{a0}#b", &["a", "a\u{a0}#b"]),
            ("echo x | rm -rf a\\\n#b", &["a", "a#b"]),
            ("echo x | grep a # c \\\nrm -rf d", &["d"]),
            ("echo a | grep a > out # note", &[]),
            ("echo a | grep a > out;#note", &[]),
            (
                "echo x | printf '%s\\n' $'a\\' #b' > out ; echo ran > ran",
                &[],
            ),
        ];
        let mismatches = cases
            .iter()
            .filter_map(|(command, files)| {
                let original = Scratch::new(files).run(command);
                let rearranged = rearrange_pipe_command(command);
                let evaluated = Scratch::new(files).run(&format!("eval {rearranged}"));
                (original != evaluated).then(|| (*command, rearranged, original, evaluated))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    #[test]
    fn complex_pipe_uses_official_eval_redirect_fallback() {
        assert_eq!(
            rearrange_pipe_command("printf '%s' \"$(echo hi)\" | cat"),
            "'printf '\"'\"'%s'\"'\"' \"$(echo hi)\" | cat' < /dev/null"
        );
        assert_eq!(
            rearrange_pipe_command("echo $VALUE | cat"),
            "'echo $VALUE | cat' < /dev/null"
        );
    }
}
