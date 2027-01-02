# Windows support

Tracking issue: [#123](https://github.com/anthonyamaro15/nevi/issues/123).

CI runs the full `cargo test` suite on `windows-latest` (the `windows` job in
`.github/workflows/rust.yml`), without the perf budget guards or the Neovim
oracle. Tests that can't pass on Windows yet are skipped there with
`#[cfg_attr(windows, ignore = "...")]`, and are listed below by cause so each
fix can un-ignore its group. They still run on macOS and Linux.

`.gitattributes` checks text files out with LF on every platform: some tests
`include_str!` repo files and compare them byte for byte.

## Windows-specific gaps found so far

- **Every keystroke ran twice.** crossterm's Windows console backend emits
  both a `Press` and a `Release` `Event::Key` per keystroke, unlike Unix.
  `read_event`/`read_key` (`src/terminal/mod.rs`) now drop `KeyEventKind::Release`.
- **Startup crashed pushing keyboard enhancement.** crossterm has no real Windows
  implementation of it: `PushKeyboardEnhancementFlags` always errors there with
  `Unsupported`. `enter_editor_screen` (`src/terminal/session.rs`) now stores
  whether the push succeeded instead of assuming it did, and `leave_editor_screen`
  pops only when it did. This also sidesteps `supports_keyboard_enhancement()`,
  which on Unix opens `/dev/tty` and blocks without a real terminal to answer.
- **Leaving the editor screen could panic.** Windows' `EnableMouseCapture`/
  `DisableMouseCapture` bypass the `Write` sink entirely and call
  `SetConsoleMode` on the real console handle. Disabling mouse capture before
  it was ever enabled in the process panics with `"Initial console modes not
  set"`. `leave_editor_screen` now only disables it when `mouse_capture_enabled`
  is actually true.
- **No git signs for a file named on the command line.** `canonicalize()`
  returns verbatim paths (`\\?\C:\...`) on Windows, which never match the
  `C:/...` workdir paths git2 reports, and they also leaked into the
  recent-files list and the start screen. Product code now canonicalizes
  through `nevi::paths::canonicalize` (`src/paths.rs`), which uses the `dunce`
  crate on Windows to drop the prefix whenever the plain form names the same
  file, and is exactly `std::fs::canonicalize` everywhere else. Paths that
  need the prefix keep it (longer than `MAX_PATH`, or a reserved name such as
  `nul.txt`), so code that canonicalizes two paths only to compare them
  (`relative_to_workdir` in `src/git/mod.rs`) stays on `std::fs::canonicalize`.
- **Language servers and formatters installed by npm never started.** The
  command lookup (`src/command_resolver.rs`) joined the bare name to each
  `PATH` directory and took any file as executable, so it found npm's
  extensionless `#!/bin/sh` script beside `prettier.cmd`, and `:checkhealth`
  missed `rust-analyzer.exe`. `Command::new` with a bare name only tries
  `.exe`, so `.cmd` shims could not start either. On Windows the lookup now
  follows `PATHEXT` (`.COM;.EXE;.BAT;.CMD` when unset): each `PATH` directory
  in order, and within one directory each extension in `PATHEXT` order. Only
  `.com`, `.exe`, `.bat` and `.cmd` count; the other stock `PATHEXT` entries
  (`.JS`, `.VBS`, ...) run only through a shell's file association. A
  name that already ends in one of those extensions is used as written, and
  path-like commands get the same treatment. The TypeScript server is
  recognised for its init options by its resolved name, `.cmd` or `.exe`. The LSP and formatter spawns
  run the resolved path, extension included, which std starts through
  `cmd.exe` for a `.cmd` or `.bat`. std refuses to pass a batch file an
  argument with a newline or carriage return in it; no file path contains
  one, so `{file}` is safe, and a configured argument that does fails to
  spawn with an error. Off Windows the formatter still spawns its command as
  written.
- **`:!cmd` and `:LazyGit` needed an `sh` on `PATH`.** They ran through
  `sh -c`, which only Git for Windows or similar provides. On Windows
  `nevi::shell::command_for` (`src/shell.rs`) now picks the shell: `SHELL`
  when it names a program the command lookup above can find (Git Bash
  hands it to Windows programs as a Windows path, such as
  `C:\Program Files\Git\usr\bin\bash.exe`), otherwise
  PowerShell, `pwsh` when it is on `PATH` and Windows PowerShell
  (`powershell.exe`) when it is not. A `SHELL` that cannot be found, such as
  an unconverted `/bin/bash`, falls back the same way as an unset one. The
  shell's file name decides how the line is passed: PowerShell gets
  `-NoLogo -NoProfile -Command <line>`, so no profile is loaded and the
  execution policy is left as the user set it; `cmd` gets
  `/D /S /C "<line>"` passed raw, so a line that starts and ends with its own
  quotes runs as typed; any other shell gets `-c <line>`. Off Windows it is
  still `sh -c <line>`, and `SHELL` is not consulted.
- **Copilot never found Node.js.** `find_node` (`src/copilot/mod.rs`) took
  `copilot.node_path` only when that exact file existed, then tried three
  Unix paths and `which node`. Windows has no `which` outside Git Bash, and
  there it prints `/c/Program Files/nodejs/node`, which Windows programs
  cannot open. On Windows a configured `node_path` now goes through the
  command lookup above, so `node`, `C:/Program Files/nodejs/node` and the
  full path to `node.exe` all work. One it cannot find falls back to `node`
  on `PATH`, looked up the same way, and an extensionless `node` file is
  not taken for Node. The server is spawned with the path that was found,
  extension included. Off Windows `find_node` is unchanged.
- **Copilot never found a language server installed by a Neovim or Vim
  plugin.** `find_server` (`src/copilot/mod.rs`) only searched the macOS and
  Linux plugin directories under the home folder, plus
  `~/.vscode/extensions`, so a copilot.lua or copilot.vim install needed
  `copilot.server_path` set. Neovim's `stdpath('data')` on Windows is
  `nvim-data` under `XDG_DATA_HOME` when that is set, otherwise under
  `%LOCALAPPDATA%`. After the Unix list, Windows now also searches the same
  layouts in that folder: lazy.nvim's `nvim-data\lazy\copilot.lua`, packer's
  `nvim-data\site\pack\packer\start\copilot.lua` and vim-plug's
  `nvim-data\plugged\copilot.vim`, plus vim-plug for Vim in
  `~\vimfiles\plugged\copilot.vim`, in the order of the Unix list and before
  `~/.vscode/extensions`. Off Windows `find_server` is unchanged. These are
  the layouts the Unix list already knows (`copilot/dist` and `copilot/js`
  inside the plugin). Current copilot.vim keeps the server in
  `copilot-language-server/dist`, and current copilot.lua no longer ships a
  `copilot` folder, so those installs still need `copilot.server_path` on
  every platform; that is not a Windows gap.

## Still open

- Job control (`Ctrl-Z` suspend, `:stop`) is a no-op on Windows (no SIGTSTP).
- The floating terminal starts `$SHELL`, falling back to `/bin/sh`. Without
  `SHELL` set (PowerShell, cmd) it fails to start. With it set (Git Bash) it
  starts, but closing a session can hang (see below).
- Stopping a server or a timed-out formatter that runs through a `.cmd`
  shim kills the `cmd.exe` std started, not the process it runs (`node`,
  for an npm shim), which keeps running until it exits by itself. A
  language server also gets the LSP `exit` notification first.
- Anything outside manual testing of normal/insert mode and the terminal
  hand-off above is unverified on Windows.

## Tests ignored on Windows

Product bugs, to fix and then un-ignore:

- **Closing a floating terminal hangs.** `FloatingTerminal` close joins a
  reader thread that never sees EOF under ConPTY (seen with `SHELL` set):
  `floating_terminal::tests::terminal_session_control_shortcuts_manage_sessions`,
  `terminal::tests::floating_terminal_minimal_uses_square_corners`,
  `terminal::tests::floating_terminal_rich_uses_glyph_table_corners_and_title_icon`,
  `terminal::tests::terminal_only_frame_replaces_every_underlying_popup_cell`,
  `terminal::tests::terminal_only_render_hides_cursor_without_synchronized_updates`.
- **Floating terminal falls back to `/bin/sh`** when `SHELL` is unset, so
  the session fails to spawn:
  `floating_terminal::tests::terminal_session_control_shortcuts_follow_configured_keys`,
  `terminal::tests::floating_terminal_wide_glyph_does_not_overflow_right_border`,
  `terminal::tests::leader_terminal_rename_prefills_active_session_command`,
  `terminal::tests::terminal_only_render_writes_one_complete_frame`.
  From Git Bash, where `SHELL` is set, the session starts and these are then
  exposed to the close hang above: the first and third hung in some runs.
- **Path separators.** Project-relative paths are shown as `src\a.rs`, and
  picker rows only shorten paths at `/`:
  `dashboard::tests::recent_entries_show_project_relative_path_and_label`,
  `finder::file_picker::tests::custom_ignore_patterns_exclude_files_under_ignored_directories`,
  `finder::tests::open_files_streams_and_sorts_alphabetically_on_finish`,
  `editor::tests::project_replace_preview_opens_read_only_buffer_without_mutating_files`,
  `terminal::tests::lsp_pickers::references_show_each_line_of_code_with_the_symbol_title`.
- **Case-only rename.** `is_same_file` falls back to comparing paths off Unix,
  so `Notes.txt` to `notes.txt` is refused as an overwrite:
  `terminal::tests::rename_file_command_allows_a_case_only_rename`.
- **External changes can be missed (flaky).** `Buffer::has_external_changes`
  only checks `mtime > last_mtime`. Windows file times come from a coarse
  clock, so a write in the same tick as the editor's own is missed and a
  plain `:w` overwrites it. About 1 in 6 isolated runs failed:
  `save_runtime::tests::force_intent_survives_lsp_success_failure_and_timeout`
  (binary).

Test fixtures that assume Unix:

- **Unix tools as stand-in formatters or language servers** (`sh`, `sed`,
  `cat`, `false`). They pass from Git Bash, whose `PATH` has them, and fail
  from PowerShell:
  `editor::formatting::tests::{explicit_format_shares_resolver_without_saving, formatter_policy_prefers_external_without_error_fallback, hidden_formatting_preserves_active_editor_state}`,
  `editor::save::tests::save_rechecks_conflicts_after_formatting`,
  `formatter::tests::{formatter_returns_timeout_when_process_exceeds_limit, command_that_exits_without_reading_its_input_still_formats, command_that_fails_before_reading_its_input_reports_its_own_error}`,
  `lsp::client::tests::{did_save_sends_a_text_free_notification_for_the_uri, the_next_server_edit_waits_for_the_answer_and_gets_the_new_version}`,
  `lsp::tests::a_server_that_exits_reports_a_fatal_channel_closed_error`,
  `terminal::save_commands::tests::{colon_format_uses_languages_toml_formatter, colon_write_formats_with_languages_toml_then_saves, ctrl_s_matches_colon_write, exit_formats_only_when_dirty_and_skips_lsp, force_write_formats_then_overwrites_external_changes, save_status_preserves_filename_formatter_and_batch_wording, write_all_resolves_each_dirty_named_buffer, write_quit_all_formats_external_only_per_dirty_buffer, write_quit_formats_external_then_closes, write_uses_shared_format_policy_and_saves_after_failure, zz_formats_only_when_dirty_and_preserves_pane_rules}`,
  and in the binary `save_runtime::tests::{failed_flush_runs_new_command_and_keeps_both_results, new_save_or_format_flushes_the_previous_transaction, write_quit_flushes_pending_saves_without_waiting_for_lsp}`.
- **Relative path across drives.**
  `editor::workspace_edit::tests::project_replace_blocks_a_dirty_buffer_opened_with_a_relative_path`
  builds its relative path by climbing from the working directory to `/`. On
  Windows the temp dir can be on another drive than the checkout (on GitHub's
  runners the checkout is on `D:`), and no relative path crosses drives.

Compiled out on Windows with `#[cfg(unix)]`, because Windows forbids control
characters in file names:
`terminal::tests::control_chars::{file_names_in_the_statusline_and_bufferline_draw_control_characters_as_blanks, file_names_in_the_explorer_draw_control_characters_as_blanks, dashboard_recent_files_draw_control_characters_as_blanks}`.

Compiled out on Windows with `#[cfg(not(windows))]`, because Windows spawns
the resolved path rather than the configured name:
`command_resolver::tests::command_on_path_uses_configured_name_for_spawn`.
`command_resolver::tests::windows_tests::found_command_is_spawned_by_its_resolved_path`
covers Windows.
