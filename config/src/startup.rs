//! Turning `compositor.startup` command lines into argv.
//!
//! The compositor execs directly — there is no shell in between — so the
//! splitting has to happen here. It is deliberately not a shell: no globbing,
//! no `$VAR`, no `&&`. Quotes are honoured because wallpaper paths have spaces
//! in them, and a user who writes `swaybg -i "~/My Pictures/wall.png"` should
//! not have to learn why that failed.

/// Splits one command line into argv, honouring `"…"` and `'…'`.
///
/// A quote groups; it never survives into the argument. An unterminated quote
/// runs to the end of the line rather than erroring — the user's intent is
/// unambiguous and a startup entry is not worth failing the load over.
pub fn split_argv(line: &str) -> Vec<String> {
    let mut argv = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;

    for ch in line.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                // `""` on its own is a real, empty argument.
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    argv.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(ch);
                started = true;
            }
        }
    }

    if started {
        argv.push(current);
    }
    argv
}

/// Every startup entry as argv, with blank lines dropped.
pub fn commands(lines: &[String]) -> Vec<Vec<String>> {
    lines
        .iter()
        .map(|line| split_argv(line))
        .filter(|argv| !argv.is_empty())
        .collect()
}

/// One program to start, and where its line came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupEntry {
    pub argv: Vec<String>,
    pub from_session: bool,
}

/// The session programs, then the user's own programs that are not session
/// programs too. A session program whose argv[0] is in `disabled` is dropped.
/// A home from an earlier release can still list a session program in
/// `startup`. That copy does not start two times, and it stays off when the
/// session program is disabled.
pub fn startup_entries(
    session: &[String],
    user: &[String],
    disabled: &[String],
) -> Vec<StartupEntry> {
    let session_commands = commands(session);
    let user_entries: Vec<StartupEntry> = commands(user)
        .into_iter()
        .filter(|argv| !session_commands.contains(argv))
        .map(|argv| StartupEntry {
            argv,
            from_session: false,
        })
        .collect();
    let mut entries: Vec<StartupEntry> = session_commands
        .into_iter()
        .filter(|argv| {
            argv.first()
                .is_some_and(|program| !disabled.contains(program))
        })
        .map(|argv| StartupEntry {
            argv,
            from_session: true,
        })
        .collect();
    entries.extend(user_entries);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_command_splits_on_whitespace() {
        assert_eq!(split_argv("swaybg -m fill"), ["swaybg", "-m", "fill"]);
        assert_eq!(split_argv("  crownbar  "), ["crownbar"]);
    }

    #[test]
    fn quotes_keep_a_path_with_spaces_in_one_argument() {
        assert_eq!(
            split_argv(r#"swaybg -i "/home/me/My Pictures/wall.png""#),
            ["swaybg", "-i", "/home/me/My Pictures/wall.png"]
        );
        assert_eq!(
            split_argv("sh -c 'echo hello world'"),
            ["sh", "-c", "echo hello world"]
        );
    }

    #[test]
    fn a_quote_groups_without_separating() {
        // Adjacent quoted and bare text is one argument, as in a shell.
        assert_eq!(split_argv(r#"--css="a b".conf"#), ["--css=a b.conf"]);
        assert_eq!(split_argv(r#"foo ""#), ["foo", ""]);
    }

    #[test]
    fn an_unterminated_quote_runs_to_the_end() {
        assert_eq!(split_argv(r#"foo "bar baz"#), ["foo", "bar baz"]);
    }

    #[test]
    fn blank_entries_are_dropped_rather_than_spawned() {
        let lines = vec!["crownbar".to_string(), "   ".to_string(), String::new()];
        assert_eq!(commands(&lines), [vec!["crownbar".to_string()]]);
    }

    fn lines(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|entry| (*entry).to_owned()).collect()
    }

    fn argvs(entries: &[StartupEntry]) -> Vec<Vec<&str>> {
        entries
            .iter()
            .map(|entry| entry.argv.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn a_session_program_in_the_user_list_starts_one_time() {
        let entries = startup_entries(
            &lines(&["crownpaper", "crownos-theme-engine watch"]),
            &lines(&["crownpaper", "crownos-theme-engine  watch", "kitty"]),
            &[],
        );
        assert_eq!(
            argvs(&entries),
            [
                vec!["crownpaper"],
                vec!["crownos-theme-engine", "watch"],
                vec!["kitty"]
            ]
        );
        let origins: Vec<bool> = entries.iter().map(|entry| entry.from_session).collect();
        assert_eq!(origins, [true, true, false]);
    }

    #[test]
    fn a_disabled_session_program_is_dropped_by_its_exact_name() {
        let entries = startup_entries(
            &lines(&["crowndock", "crownbar --compact", "crownbar-extra"]),
            &[],
            &lines(&["crownbar", "crowndoc"]),
        );
        assert_eq!(argvs(&entries), [vec!["crowndock"], vec!["crownbar-extra"]]);
    }

    #[test]
    fn the_user_can_still_start_a_program_that_is_disabled_for_the_session() {
        let entries = startup_entries(
            &lines(&["crownbar"]),
            &lines(&["crownbar --mine"]),
            &lines(&["crownbar"]),
        );
        assert_eq!(argvs(&entries), [vec!["crownbar", "--mine"]]);
        assert!(!entries[0].from_session);
    }

    #[test]
    fn an_old_user_copy_of_a_disabled_session_program_stays_off() {
        let entries = startup_entries(
            &lines(&["crownbar"]),
            &lines(&["crownbar"]),
            &lines(&["crownbar"]),
        );
        assert!(entries.is_empty());
    }
}
