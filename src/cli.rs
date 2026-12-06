// Copyright (c) 2007 Nicholas Marriott <nicholas.marriott@gmail.com>
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF MIND, USE, DATA OR PROFITS, WHETHER
// IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING
// OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//! The command line of the tmux-rs binary, parsed with clap.
//!
//! The flags are tmux's, and they parse as tmux's getopt does: flags
//! may be combined (`-2u`, `-vv`, `-Lname`) and given more than once,
//! and the first argument that is not a flag starts the tmux command,
//! so the command's own flags (`split-window -h`) are left to it. Where
//! clap's defaults differ, the exit status is tmux's: 0 for help and 1
//! for an error.

#![forbid(unsafe_code)]

use std::ffi::OsString;

use clap::Parser;
use clap::error::ErrorKind;

/// The usage line, as tmux 3.8 prints it.
const USAGE: &str = "tmux-rs [-2CDhlNuVv] [-c shell-command] [-f file] [-L socket-name]
               [-S socket-path] [-T features] [command [flags]]";

/// The flags of the tmux-rs binary and the command after them.
#[derive(Debug, Parser)]
#[command(
    name = "tmux-rs",
    about = "A terminal multiplexer: a port of tmux to Rust.",
    override_usage = USAGE,
    after_help = "Without a command, tmux-rs runs new-session. \
                  'tmux-rs list-commands' lists the commands and their flags.",
    disable_version_flag = true,
    // getopt takes a flag more than once, the last value winning.
    args_override_self = true,
)]
pub struct Cli {
    /// Assume the terminal supports 256 colours (the 256 feature).
    #[arg(short = '2')]
    pub colours_256: bool,

    /// Start in control mode; given twice (-CC), without echo, for
    /// applications.
    #[arg(short = 'C', action = clap::ArgAction::Count)]
    pub control: u8,

    /// Run shell-command with the default shell, as a login shell
    /// would with -c.
    #[arg(short = 'c', value_name = "shell-command", conflicts_with = "command")]
    pub shell_command: Option<OsString>,

    /// Do not start the server as a daemon. This also turns the
    /// exit-empty option off. A command may not be given.
    #[arg(short = 'D', conflicts_with = "command")]
    pub no_fork: bool,

    /// Read this configuration file instead of the default ones. May be
    /// given more than once.
    #[arg(short = 'f', value_name = "file")]
    pub files: Vec<OsString>,

    /// Use this socket name in the socket directory, to run a separate
    /// server.
    #[arg(short = 'L', value_name = "socket-name")]
    pub label: Option<OsString>,

    /// Behave as a login shell.
    #[arg(short = 'l')]
    pub login: bool,

    /// Do not start the server, even for a command that would.
    #[arg(short = 'N')]
    pub no_start_server: bool,

    /// Ignored, for compatibility.
    #[arg(short = 'q', hide = true)]
    pub quiet: bool,

    /// Use this path for the server's socket; -L is then ignored.
    #[arg(short = 'S', value_name = "socket-path")]
    pub path: Option<OsString>,

    /// Set terminal features for the client, separated by commas or
    /// colons. May be given more than once.
    #[arg(short = 'T', value_name = "features")]
    pub features: Vec<OsString>,

    /// Write UTF-8 output to the terminal even if the locale (`LC_ALL`,
    /// `LC_CTYPE` or `LANG`) does not say UTF-8.
    #[arg(short = 'u')]
    pub utf8: bool,

    /// Print the version.
    #[arg(short = 'V', long = "version")]
    pub version: bool,

    /// Log verbosely to a file in the current directory; given twice,
    /// more verbosely.
    #[arg(short = 'v', action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// The tmux command to run, with its flags.
    #[arg(value_name = "command", trailing_var_arg = true, num_args = 0..)]
    pub command: Vec<OsString>,
}

impl Cli {
    /// Parses `args`, the program name first.
    pub fn try_parse_args(
        args: impl IntoIterator<Item = OsString>,
    ) -> Result<Self, clap::Error> {
        Self::try_parse_from(args)
    }

    /// Parses `args`, the program name first. Prints help, or an error
    /// and exits with tmux's status: 0 after help, 1 after an error.
    pub fn parse_args_or_exit(args: impl IntoIterator<Item = OsString>) -> Self {
        match Self::try_parse_args(args) {
            Ok(cli) => cli,
            Err(e) => {
                let status = match e.kind() {
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                    _ => 1,
                };
                // print() writes help to stdout and errors to stderr.
                _ = e.print();
                std::process::exit(status)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_args(std::iter::once("tmux-rs").chain(args.iter().copied()).map(OsString::from))
    }

    fn command(cli: &Cli) -> Vec<&str> {
        cli.command.iter().map(|s| s.to_str().unwrap()).collect()
    }

    #[test]
    fn the_command_keeps_its_own_flags() {
        let cli = parse(&["split-window", "-h", "-d", "-V"]).unwrap();
        assert_eq!(command(&cli), ["split-window", "-h", "-d", "-V"]);
        assert!(!cli.version);
    }

    #[test]
    fn flags_before_the_command() {
        let cli = parse(&["-L", "work", "-f", "/dev/null", "new", "-d"]).unwrap();
        assert_eq!(cli.label.as_deref(), Some("work".as_ref()));
        assert_eq!(cli.files, ["/dev/null"]);
        assert_eq!(command(&cli), ["new", "-d"]);
    }

    #[test]
    fn combined_and_attached_flags() {
        let cli = parse(&["-2uvv", "-Lname", "-f/a", "-f", "/b"]).unwrap();
        assert!(cli.colours_256 && cli.utf8);
        assert_eq!(cli.verbose, 2);
        assert_eq!(cli.label.as_deref(), Some("name".as_ref()));
        assert_eq!(cli.files, ["/a", "/b"]);
        assert!(cli.command.is_empty());
    }

    #[test]
    fn a_flag_given_twice() {
        let cli = parse(&["-CC", "-u", "-u", "-S", "/a", "-S", "/b"]).unwrap();
        assert_eq!(cli.control, 2);
        assert!(cli.utf8);
        assert_eq!(cli.path.as_deref(), Some("/b".as_ref()));
    }

    #[test]
    fn double_dash_ends_the_flags() {
        let cli = parse(&["-u", "--", "-x"]).unwrap();
        assert_eq!(command(&cli), ["-x"]);
        let cli = parse(&["new", "--", "-x"]).unwrap();
        assert_eq!(command(&cli), ["new", "--", "-x"]);
    }

    #[test]
    fn unknown_flags_are_errors() {
        for flag in ["-x", "-d", "-U"] {
            let e = parse(&[flag]).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::UnknownArgument, "{flag}");
        }
    }

    #[test]
    fn a_missing_value_is_an_error() {
        assert!(parse(&["-L"]).is_err());
    }

    #[test]
    fn no_command_with_c_or_d() {
        assert!(parse(&["-c", "true"]).is_ok());
        assert!(parse(&["-c", "true", "ls"]).is_err());
        assert!(parse(&["-D"]).is_ok());
        assert!(parse(&["-D", "ls"]).is_err());
    }

    #[test]
    fn help_and_version() {
        assert_eq!(parse(&["-h"]).unwrap_err().kind(), ErrorKind::DisplayHelp);
        assert_eq!(parse(&["--help"]).unwrap_err().kind(), ErrorKind::DisplayHelp);
        assert!(parse(&["-V"]).unwrap().version);
        assert!(parse(&["--version"]).unwrap().version);
    }

    #[test]
    fn arguments_need_not_be_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let name = OsString::from_vec(b"\xff".to_vec());
        let args = ["tmux-rs".into(), "-L".into(), name.clone(), "new".into(), name.clone()];
        let cli = Cli::try_parse_args(args).unwrap();
        assert_eq!(cli.label, Some(name.clone()));
        assert_eq!(cli.command[1], name);
    }

    #[test]
    fn the_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
