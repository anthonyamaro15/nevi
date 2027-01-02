# Changelog

## Unreleased

### Performance

- With three modified buffers, `:wa` now starts one Git status scan instead of three. It also updates the gutter signs for every saved buffer. (#539)
- Re-indenting many lines with `=` no longer counts the brackets again from the top of the file for every line, which made large files slow. `gg=G` on a 2,100 line Rust file with scrambled indentation went from about 1.03 seconds to about 0.14. The resulting indentation is the same as before.
- Syntax highlighting copies the file's text much faster before each reparse. After a one-character edit in an 18,000 line Rust file, the reparse went from about 3ms to about 0.5ms.

### Vim Compatibility

- Repeating a case operator changes the line before the next command. For example, `gUgU` works like `gUU`. Both keep the cursor in the indentation if it started there. Verified against real Neovim.
- `gu`, `gU` and `g~` now work with `f`, `F`, `t`, `T` and their repeats (`;` and `,`). For example, `gUt;` uppercases the text before a semicolon. Verified against real Neovim.
- In Visual mode, `Ctrl+a` and `Ctrl+x` add to or subtract from the first selected number on each line. With `g` the step grows on each numbered line. For example, `Vjj2g Ctrl+a` changes three lines of `1` to `3`, `5`, `7`. (#516) Verified against real Neovim.
- `Home`, `End` and `Del` now work in Insert mode. `Home` and `End` move to the start and past the end of the line and start a new undo step, and `Del` deletes the character under the cursor or, at the end of a line, joins the next one. (#472) Verified against real Neovim.
- With `wrap` on, `H`, `M` and `L` now count screen rows instead of file lines. Before, `L` could aim at a line below the window, which scrolled that line to the top like a page down, and `dL` and `yL` reached past the last visible line. Moving down past the bottom row now scrolls only as far as needed instead of putting the cursor line at the top.
- `J`, `~`, `&`, `gJ` and `g&` typed after an operator now cancel it, as in Vim. `dJ` used to join the lines, `d~` toggled case and `d&` repeated the last substitute. (#341)
- `d%`, `c%` and `y%` no longer leave out the character under the cursor when `%` jumps back to an earlier bracket, such as from a closing bracket to its opening one. On `f(a, [b])`, `$d%` gives `f` instead of `f)`, and on `(a) b`, `ld%` gives `) b` instead of `a) b`. A charwise yank also leaves the cursor at the start of the yanked text, so `$y%` moves it to the opening bracket and `yb` to the start of the word. (#575) Verified against real Neovim.
- Deleting, changing, yanking or visually selecting the last word with `aw` or `aW` no longer takes the line break. When there is no trailing space, the text object takes the preceding space instead, leaving indentation alone on a single-word line. (#574) Verified against real Neovim.
- In Visual mode, `Home` and `End` extend the selection like `0` and `$`. Both `End` and `$` include the line break in a character selection and reach the end of each line in a block. (#514) Verified against real Neovim.
- Added `:set ignorecase` (`:set ic`) and `:set smartcase` (`:set scs`), both off by default like Neovim. With `ignorecase` on, `/foo` also finds `Foo` and `FOO`, and `?`, `n`, `N`, `*`, `#`, the search highlights, the match counter and the pattern of `:s` follow it. With `smartcase` on as well, a typed pattern that has an uppercase letter matches case again, so `/Foo` finds only `Foo`; `*` and `#` keep ignoring case. `smartcase` does nothing while `ignorecase` is off. The `no`, `!`, `inv` and `?` forms work as for the other flags, and `ignore_case` and `smart_case` under `[editor]` set them in the config. (#515) Verified against real Neovim.
- A count before `Ctrl+o` or `Ctrl+i` now moves that many positions in the jump list. If the count is larger than the list, the cursor stays where it is. (#506) Verified against real Neovim.
- After the one command of Insert mode `Ctrl+o`, typing now continues after the last character of a line when `Ctrl+o` was pressed at the end of that line, or when the cursor wanted to be further right (after `$`, `D`, `x` on the last character, or `j`/`k` from a longer line). On `original`, `A!<C-o>r#Z<Esc>` gives `original#Z` instead of `originalZ#`. (#568) Verified against real Neovim.
- In Insert mode, `Ctrl+o` now runs the command on the character under the cursor. On `original`, `i!<C-o>r#<Esc>` gives `!#riginal` instead of `#original`. (#368) Verified against real Neovim.
- `dt{char}`, `ct{char}` and `yt{char}` now cover everything before the character, like Neovim. On `foo(bar)`, `dt(` gives `(bar)` instead of `o(bar)`. Counts such as `d2ta` stopped one short in the same way. All three also work when the character is right after the cursor, where nothing happened before. `;` and `,` after `t` or `T` now go on to the next match instead of staying where they are. Verified against real Neovim.
- Visual block `A` now pads short lines with spaces so appended text lines up with the block edge, and after Esc the cursor returns to the block's top-left corner; block `$A` still appends at each line's real end without padding. (#505) Verified against real Neovim.
- `Home`, `End` and `Del` now work in the `/` and `?` search prompt. `Home` and `End` move to the start and the end of the pattern, where `Ctrl+b` and `Ctrl+e` already went, and `Del` deletes the character under the prompt cursor, so `/abc<Home>x` searches for `xabc` the way Neovim does instead of `abcx`; at the end of the pattern it deletes the character before the cursor like `Backspace`, and on an empty prompt it closes the search. The `:` command line already honoured the three keys. (#513) Verified against real Neovim.
- `q{A-Z}` records into an uppercase register and appends the keys to the macro in the lowercase one, like Neovim: after `qa` `x` `q`, pressing `qA` `l` `q` makes `@a` delete a character and then move right. With macro `a` empty, `qA` records it from scratch, and an empty `qAq` leaves it as it was. (#490) Verified against real Neovim.
- Moving the cursor with an arrow key in Insert mode starts a new undo step, like Neovim, so `u` takes back only the text typed after the arrow. On `abc`, `iX<Right>Y<Esc>u` gives `Xabc` and a second `u` gives `abc`. Before, the whole insert was one undo step. An arrow that cannot move, such as `Right` at the end of the line, does not split the step. (#508) Verified against real Neovim.
- `*` and `#` in Visual mode search forward and backward for the selected text, like Neovim's defaults. The text is matched as plain text, also inside longer words, Visual mode ends with the cursor on the match, and `n` and `N` continue with the same text. A count skips that many matches, and the unnamed register is left alone. A selection that spans lines is not searched yet. (#495) Verified against real Neovim.
- `Home`, `End`, `PageUp`, `PageDown` and `Del` now work in Normal mode. The navigation keys act like `0`, `$`, `Ctrl+b` and `Ctrl+f`, respectively (`d` then `End` is `d$`). `Del` takes no count. It removes the last digit of a pending count, including after an operator, or deletes one character under the cursor when no count is pending. `Backspace` is not mapped yet. (#471) Verified against real Neovim.
- Added the Neovim 0.11 diagnostic defaults `[D` and `]D` to jump to the first or last diagnostic in the buffer, and `Ctrl+w d` (also `Ctrl+w Ctrl+d`) to show the diagnostics for the cursor line in a float, the same as `gl`. They do not wrap: `]D` stays put when no diagnostic starts after the cursor, and `[D` when none starts before it, as in Neovim. In a buffer without diagnostics they report "No diagnostics", like `]d`. (#512)
- Added `:bfirst` (`:bf`), `:brewind` (`:br`) and `:blast` to go to the first or last buffer, and the Neovim 0.11 defaults `[B` and `]B` for the same. With a count, either key goes to that 1-based position in the buffer list. An out-of-range count reports `E86: Buffer {count} does not exist` and leaves the current buffer active. `:bl` stays `:BufferSearch`. (#511)
- A failed `n` or `N` no longer adds a jump, so the next `Ctrl+o` goes back as it does in Neovim. A counted `n` or `N` that wraps back to where it started adds no jump either. (#507) Verified against real Neovim.
- `Ctrl+g` shows the file name, whether it is modified, the line count and how far down the cursor is, like Neovim: `"src/main.rs" [Modified] 120 lines --25%--`. `g Ctrl+g` shows the cursor position in columns, lines, words and bytes: `Col 5 of 20; Line 3 of 120; Word 14 of 610; Byte 82 of 3400`, with `Char` added when the file has multibyte text. A count to `Ctrl+g` is ignored, and `g Ctrl+g` in Visual mode does not report the selection yet. (#469)
- `Ctrl+w c`, `p`, `n`, `t` and `b` now work. `Ctrl+w c` closes the current window like `:close`, and on the last window it shows "E444: Cannot close last window" instead of quitting. `Ctrl+w p` goes back to the window you used before, also after windows are moved or the current one is closed, and does nothing when that window is gone. `Ctrl+w n` opens an empty buffer in a new window, placed below like `Ctrl+w s`. `Ctrl+w t` and `Ctrl+w b` go to the top-left and bottom-right windows. (#470)
- `:update` (`:up`) saves the buffer like `:w` when it has unsaved changes, and does nothing when it has none, so the file on disk is left untouched. `:update {file}` writes to that file like `:w {file}`. (#494)
- `:pwd` (`:pw`) shows the current working directory in the status line, like Neovim. (#493)
- `@:` repeats the last Ex command run this session, and `@@` repeats it again. A count runs it that many times, and one `u` undoes all of them. A command saved in the history from an earlier session is not repeated: with none run yet, `@:` shows "No previous command line". `.` after `@:` repeats the last change, not the command. (#467) Verified against real Neovim.
- `Q` replays the macro you recorded last, like Neovim. It is not always the one `@@` repeats: `@@` follows the macro you played last. A count replays it that many times, and after `Q`, `@@` repeats the same macro. (#468) Verified against real Neovim.
- Visual mode now implements the uppercase operators `Y`, `D`, `X`, `C`, `R`, and `P` across characterwise (`v`), linewise (`V`), and blockwise (`Ctrl+v`) selections: `R` operates linewise across all three visual modes; `Y` and `X` operate linewise in `v`/`V` and blockwise in `Ctrl+v`; `D` and `C` operate linewise in `v`/`V` and from the block's left edge to the end of each line in `Ctrl+v` (with `C` repeating typed insert text across all selected block lines); and `P` pastes over the selection without overwriting the unnamed register (`""`). `S` remains surround. (#473)
- A search with `/`, `?`, `*`, `#`, `g*` or `g#` now adds the position it started from to the jump list, so `Ctrl+o` goes back there, like Neovim. Before, `Ctrl+o` after the search did not return to where it started. (#489) Verified against real Neovim.
- `_` moves to the first nonblank character of the current line. With a count it moves down one fewer line than the count, and operators such as `d_` act on whole lines. It also extends a Visual selection. (#466)
- Moving the cursor with an arrow key during a counted insert (`3i`, `3a`, `3o`) drops the count, so text typed after the arrow is inserted once instead of being repeated on Esc. `3iX<Right>Y<Esc>` on `abc` gives `XaYbc`. (#492) Verified against real Neovim.
- Recording an empty macro, as in `qaq`, now empties the register like Neovim, so a later `@a` does nothing. Before, the old macro stayed in the register and `@a` replayed it. (#491) Verified against real Neovim.

### Interface

- Resizing the terminal with the finder or Markdown preview open no longer leaves pieces of the old border on screen.
- `:set bufferline` and `:set nobufferline` show or hide the bufferline for the session, so trying it no longer needs `bufferline = true` in the config and a restart. `:set bufferline!`, `:set invbufferline` and `:set bufferline?` work as for the other flags, and the option shows up in the `:set` completion list. (#357)
- The end-of-buffer marker now starts at the left edge of each window, even with line numbers or the sign column enabled. (#415)
- An `[openers]` table in `config.toml` names a program for a file extension, such as `pdf = "zathura"`. Picking a file with that extension in the explorer or the finder starts the program with the file instead of failing to open it as text, and the status line says so. The program gets the file's path as its only argument and runs without a shell. Extensions you don't list, grep results and `:e` open as text as before. (#547)
- In a horizontal split, the separator between windows now has a row of its own. Before, it was drawn over the first line of each window below it, so after `:sp` the lower window seemed to start at line 2 and the cursor could sit on the separator. (#517)
- The theme picker (`:Themes`, `<Space>ft`) now opens in a Normal mode, like the finder: `j` and `k` move the selection, and `g` and `G` jump to the first and last theme. `i` or `/` starts filtering, as does typing any other letter, and `Esc` stops filtering without closing the picker. The hint at the bottom now matches the mode and stays inside the popup in a narrow window. Before, it said `j/k nav` while `j` and `k` were typed into the filter. `github-light` is now last in the list, so stepping through the dark themes no longer flashes a light one. (#554)
- Git gutter signs now update as you type, instead of only refreshing when a file is opened or saved. The diff runs on a background thread, and a burst of keystrokes coalesces into a single diff instead of one per key, so the gutter keeps up with your edits without slowing typing. (#463)

### Languages And Tooling

- The default TOML language server is now tombi instead of taplo, which is barely maintained. Install it with `npm install -g tombi` or `brew install tombi`. If tombi is not installed but taplo is, Nevi keeps using taplo and shows a one-line notice once per session. To keep taplo and silence the notice, put `preset = "taplo"` under `[lsp.servers.toml]` in `config.toml`. With neither installed, TOML language support does not start. tombi's formatter also reorders tables and keys when a schema defines an order, for example in `Cargo.toml`. taplo did not do that, so `:Format` and format-on-save can now change the order of a file. tombi also looks up each dependency of a `Cargo.toml` on crates.io, which taplo did not do. To turn network access off, set `command = "tombi"` and `args = ["lsp", "-q", "--offline"]` under `[lsp.servers.toml]`. (#564)

### Fixed

- An error no longer jumps back to its old line when the language server sends a late report for the text before your last edit. Reports without a version are shown as before. (#586)
- A go to definition, declaration, implementation or references jump into a file that cannot be opened (no read permission, not valid UTF-8) now shows an error and leaves the buffer, cursor and jump list as they were. Before, go to definition exited Nevi, and a references jump moved the cursor in the buffer that was already open. A definition inside the current file now only moves the cursor. (#534)
- `nevi a.rs b.rs` now opens both files in order and shows the first one. Use `--` to open names like `view`, `-draft` or `+10` literally. A path that can't be opened, such as a folder matched by `nevi *`, is skipped and named in the status line. Unknown options, unsupported `+N` line jumps and extra arguments to `nevi view` now give a usage error. (#540)
- `K` no longer shows the docs of the wrong word when the language server answers slowly. The popup opens only if the cursor is still on the word you asked about and the file has not changed since. An answer that comes too late leaves an open popup as it is, so after `KwK` a late answer for the first word no longer replaces or closes the popup of the second one. (#578)
- With the cursor on a closing bracket, `ds` and `cs` now edit the pair that ends there. They could skip it and edit the outer pair or do nothing.
- `ds` and `cs` with a bracket crashed Nevi in an empty file, such as a new one or one emptied with `dG`. `ds(` and `cs([` now show `No surrounding ( found` there and change nothing.
- If a language server failed to start or stopped, `:LspRestart` lets you retry for the current file without quitting Nevi. (#462)
- Delayed autosave now saves the file you edited even if you switch buffers or leave the explorer open. A save due while a prompt or picker has focus runs when you return to editing. (#535)
- External formatters now read and write concurrently so large buffers and formatter error output no longer stall formatting. The configured timeout covers sending input, collecting output, and waiting for the formatter to exit. Nevi stops the formatter with an error if its combined output exceeds 64 MiB. (#543)
- A `tab_width` set for a language in `languages.toml` now applies to editing, not only to how tabs are drawn. Tab in Insert mode, `>>`, `<<`, `Ctrl+t`, `Ctrl+d`, auto-indent, `o`, indented paste, LSP formatting and Copilot requests all used the global `tab_width` (Copilot a fixed 4). In a split, each pane now draws tabs with its own file's width instead of the focused pane's. (#536)
- A panic now restores the terminal before its message is printed, so the message stays readable instead of being wiped with the editor screen. `SIGTERM` (`kill <pid>`) and `SIGHUP` (closing the terminal window or tmux pane) now shut down like `:qa!`: the session state and recent files are saved and the language servers are stopped, and after `SIGTERM` the terminal is restored instead of being left in raw mode on the alternate screen. An error inside the event loop, such as a failed render, also goes through that shutdown before it is reported. A second `SIGTERM` or `SIGHUP` still ends Nevi at once. When the terminal hangs up, Nevi also takes that shutdown instead of spinning at full CPU, even when `SIGHUP` is ignored (for example under `nohup`). (#544)
- A code action that edits more than one file, such as a fix that also updates an import elsewhere, only changed the current file and skipped the rest. Code actions now apply their edits the same way as LSP rename: open buffers are changed and left for you to save with `:wa`, files that are not open are written the same safe way as `:w`, and the message reports how many files changed and any edits that were skipped or failed. (#459)
- On Windows, a file or folder named on the command line got no git signs in the gutter, no git markers in the file explorer, and no diffs in the git changes picker. The path was resolved to the `\\?\C:\...` form, which never matched the `C:/...` paths git reports. Paths are now resolved to the ordinary `C:\...` form, which also keeps the `\\?\` prefix out of the recent files list and the start screen. macOS and Linux are not affected. (#123)
- On Windows, language servers and formatters installed with npm, such as `typescript-language-server` and `prettier`, failed to start, and `:checkhealth` reported tools installed as `.exe`, such as `rust-analyzer`, as missing. Commands are now looked up on `PATH` the way Windows does it, by the extensions listed in `PATHEXT`, so `.exe`, `.cmd` and `.bat` installs are found, reported as found and started, and npm's extensionless shell script next to a `.cmd` is skipped. macOS and Linux are not affected. (#123)
- On Windows, `:!command` and `:LazyGit` only worked when an `sh` was on `PATH`, for example from Git for Windows, and failed to start from a plain PowerShell or cmd window. They now run through the shell named by `SHELL` when it can be found, and through PowerShell otherwise (`pwsh` if installed, else Windows PowerShell), without loading your PowerShell profile. A command line runs as you typed it, quotes included, in PowerShell, cmd or a shell such as bash. macOS and Linux are not affected. (#123)
- On Windows, Copilot reported "Node.js not found" even with Node.js installed, unless `copilot.node_path` named the exact `node.exe`. Node.js is now found on `PATH` the same way as other commands, and `node_path` can also be written without the `.exe`, as in `C:/Program Files/nodejs/node`, or as just `node`. A `node_path` that cannot be found falls back to the Node.js on `PATH`. macOS and Linux are not affected. (#123)
- On Windows, Copilot reported "Copilot server not found" when its language server came from copilot.lua or copilot.vim, unless `copilot.server_path` was set. Nevi only looked in the macOS and Linux plugin folders. It now also looks where Neovim keeps plugins on Windows, `%LOCALAPPDATA%\nvim-data` (or `nvim-data` under `XDG_DATA_HOME` when that is set), for lazy.nvim, packer and vim-plug installs, and in `~\vimfiles\plugged` for vim-plug in Vim. It finds the same plugin versions there as on macOS and Linux. macOS and Linux are not affected. (#123)
- After a macro or a counted `@:` that switched buffers, such as one holding `:bn`, the buffer it left kept an undo group open, so the next edits there were undone together. Leaving a buffer now closes its open undo group. (#467)
- Dot repeat after an arrow-key move in Insert mode repeats the text typed after the move. Verified against real Neovim. (#371)

- LSP rename now reports skipped edits to unopened files and leaves the file untouched when none of its edits apply. (#460)
- LSP rename and code actions now skip and report edits with a reversed range or a line past the end of an open buffer. These edits could insert stray text and count toward the total. (#484)

- While the `/` or `?` prompt was open, an unhandled `Ctrl` chord typed its letter into the pattern, so `Ctrl+g` and `Ctrl+t` inserted `g` and `t` instead of stepping through matches. They now step to the next and previous match without closing the prompt, as in Vim. The step survives `Enter` and further typing, and `Esc` still returns to where the prompt opened. A `Ctrl+Alt` chord, which is how some terminals send AltGr characters such as `@` and `{`, keeps typing its character. (#474)
- A `Ctrl` key typed where a command waits for a character was read as the plain letter, so `r` `Ctrl+z` wrote a `z`, `@` `Ctrl+a` ran macro `a` and `g` `Ctrl+c` in Visual mode commented the selection. `r`, `f`, `F`, `t` and `T` now take the control character, and a `Ctrl` key no longer names a register, mark, macro, surround or text object. `r` ignores the ones Vim gives another meaning, such as `Ctrl+v`. (#364) Verified against real Neovim.
- `:vs file` and `:sp file` now reuse an already-open buffer instead of creating a second copy. Edits are shared between panes, including when a file is named through a relative path or symlink. (#451)
- An LSP rename could apply every edit twice when the server sent both `changes` and `documentChanges`, which corrupted the renamed text. Nevi now reads `documentChanges` when it is present, and edits to the same file are applied together. (#450)
- A code action had the same problem: when the server sent both `changes` and `documentChanges`, its edits were applied twice, and separate entries for one file could land on the wrong line. Code actions now read their edits the same way as rename. (#453)
- `:ProjectReplaceApply` could rewrite a file on disk while a buffer still held unsaved changes to it, when that buffer was opened through a symlink or another spelling of the path. It also wrote files in place, stopped at the first failed write, and cleared the undo history of open files. Open files are now changed in the buffer as one undo step and left for you to save with `:wa`. Other files are written the same safe way as `:w`, a read-only buffer blocks the apply, and a failed write is reported with the number of files that were changed. (#452)
- After an LSP rename, the file explorer kept showing the changed files as unmodified, and the git signs in the gutter were not updated, until something else such as a save refreshed them. Both now update right after the rename. (#454)
- The language server for the file named on the command line, as in `nevi main.rs`, did not start until the first key press, so diagnostics and the ready mark waited for it. If that first key was an LSP command such as `K` or `gd`, it was dropped while the server started, and the message only said the server was starting. The server now starts as soon as the file is shown, and a request made while it is still starting says `LSP: still starting, request not sent`. (#455)
- Opening a file that does not exist yet from the command line, as in `nevi deploy.sh` in a folder with no project marker, showed `✗ bash-language-server stopped unexpectedly` and left the project tag out of the status line. The path stayed relative when it could not be resolved, so the project root was empty and the server was started with a relative root. The path is now made absolute even when the file does not exist yet, so the project root, the status line and the language server behave the same as for an existing file. (#461)
- The theme picker (`:Themes`) keeps its right border straight when a theme name is cut off with `…`, or when a name or the search text has non-ASCII characters such as `café` or CJK. Those rows used to end a column or more early, and a long CJK name could run past the border. (#538)
- Picking a code action returned as a plain LSP `Command` (with `command` as a string rather than a nested object) dropped its command name and showed `Applied '<title>'` while doing nothing. Nevi now keeps the command name and runs the command. (#458)
- Code actions that run a command on the language server now work, such as "Move to a new file" in TypeScript. Before, an action with only a command showed `Action '<title>' requires server-side command`. Edits the server asks for while the command runs are made like those of a rename: open files are changed in their buffer and left for you to save with `:wa`, and files that are not open are written. Such an edit is refused as a whole when the text has changed since you picked the action (or an earlier one that still runs), when you are in another file, when another open file it touches has unsaved changes, or when it creates, renames or deletes files. The message line says what was applied, why an edit was refused, or what error the server answered with. (#457)
- When a rename or a code action removed text and added text at the same place in a file that was not open, or added two pieces of text there, they could end up in the wrong place and break the file. (#457)
- Jumping to an LSP location landed the cursor past the symbol on any line carrying characters outside the Basic Multilingual Plane before it, such as emoji, because the server sends the column in UTF-16 code units while the cursor column is a character index and the two were used interchangeably. `gd`, a single reference and the references picker now go through one helper that converts the column and clamps it into the line, which also covers the fourth jump site in the references picker. (#464)
- Signature help no longer closes too early on a line that has emoji or other characters outside the Basic Multilingual Plane before the call. With two or more of them the popup closed as soon as you typed the first argument, and with one it closed when you moved the cursor back next to the `(`. (#537)

## 0.4.1 - 2026-11-22

Nevi 0.4.1 is a fix release, and upgrading is recommended. It closes a group
of crashes and freezes that a file, a theme or a language server could cause.
The crashes also lost unsaved changes. It makes the files Nevi saves readable
only by you, and it stops a paste from running as keys. It also adds more `:set` options, the `fillchars` option, and the first
fixes for Windows.

Existing config files keep working. Two things behave differently:

- A paste in Normal mode inserts the text after the cursor. It used to be
  typed as keys.
- Keys that come from a `[[keymap.normal]]` or `[[keymap.visual]]` mapping are
  no longer mapped again, like Vim's `noremap`.

### Vim Compatibility

- `:set` now understands `number`, `relativenumber`, `wrap`, `cursorline`, `tabstop`, and `scrolloff`, with Vim's short names (`nu`, `rnu`, `cul`, `ts`, `so`) and forms: `:set nu`, `:set nonu`, `:set nu!`, `:set invnu`, `:set ts=2`, and `:set so?` to show a value. Several options can follow one `:set`, like `:set nu rnu so=3`. Until now it only knew `mouse` and `signcolumn`. The changes last until you quit. (#409)
- Added Vim's `fillchars` option, for the `eob` item only: the character on rows past the end of the file. Rich mode leaves those rows blank, so `fillchars = "eob:~"` under `[editor]`, or `:set fcs=eob:~` for the session, brings back the `~` column from Vim. `:set fcs=eob:\ ` blanks it in minimal mode. Nvim's other items, such as `vert:|`, are accepted and ignored, so a value copied from an nvim config still loads. `:set` now also takes Vim's backslash escapes, so a value can end in a space. (#331)

### Interface

- After `:set `, the completion popup lists the options with their current values, like `tabstop 4` or `wrap off`, and narrows as you type. It used to offer command names such as `:TerminalSelect`. Tab completes the option name, keeps a `no` or `inv` prefix, and adds `=` for an option that takes a value. (#410)

### Fixed

- Drawing some files could freeze the editor for seconds or minutes, with no way to interrupt it, even when the file was small. Some syntax trees made finding the colours for a line extremely slow. Nevi now limits how long this may take for each line and for each screen, and when a limit runs out, syntax highlighting turns off for that file and the message line says `Syntax highlighting off: file too slow to highlight`, once per buffer. Colours come back after an edit makes the file quick to highlight again. The file picker preview and hover popups use the same limit. (#447)
- Opening or editing some small files could freeze the editor for many seconds, with no way to interrupt it. Reading the file's syntax took that long for a few kinds of text. Reading the syntax now has a time limit that grows with the size of the file, from 150 ms for 100 KB to 0.6 s for 1 MB. When it runs out, the file is shown without syntax highlighting and the message line says `Syntax highlighting off: file too slow to highlight`, once per buffer. Nevi tries again after each pause in editing, so colours come back when an edit makes the file quick to read. The file picker preview and hover popups use the same limit. (#448)
- Language-server hover and rename now use the correct document when a file is opened with a relative path such as `:e src/main.rs`. (#446)
- Nevi no longer writes to `/tmp/nevi_debug.log`. Key presses that took longer than usual to handle were logged there along with the key typed, in a file other users on the machine could read. The same timings are still available in memory through `:WhySlow`. (#405)
- A fresh install no longer shows `Copilot: Copilot server not found...` on every launch. Copilot is on by default, so that error was the first thing a new user saw on a machine without it. Nevi now stays quiet when Node.js or the Copilot server isn't installed, unless the config sets `enabled = true`, `server_path`, or `node_path` under `[copilot]`. `:CopilotStatus` and `:CopilotAuth` now give the reason instead of `Copilot: Starting...` and a sign-in prompt that never came. (#406)
- A mapping whose `to` contains its own `from`, like `n` to `nzz` or `x` to `"_x`, no longer crashes Nevi with a stack overflow, which also left the terminal in raw mode and lost unsaved changes. Keys that come from a `[[keymap.normal]]` or `[[keymap.visual]]` mapping are no longer mapped again, like Vim's `noremap`, so `n` in `nzz` is the built-in `n`. The leader key still works inside a mapping, and a leader mapping that runs itself now stops with a message instead of crashing. (#407)
- An external formatter that exits without reading all of its input no longer fails with `Failed to send content to formatter: Broken pipe`. Nevi now uses the command's exit code and output, so a formatter that printed a result still formats the buffer, and one that failed early shows its own error message. (#408)
- A terminal that reports no size is now treated as 80x24, like Vim. A pty gives 0x0 when its size was never set, for example in a script or a test harness. Before, the layout ran on that zero size: a debug build aborted with a subtraction overflow on `:` or `/`, and a release build drew at wrapped-around positions. The theme picker has the same kind of guard for a window narrower than 12 columns. (#412)
- Switching to a split pane now brings its cursor back into view if the pane's text area shrank while it was inactive. Turning the sign column on, a diagnostic arriving under `sign_column = "auto"`, or a terminal resize could leave the other pane's cursor drawn past its edge for a frame after switching back. Only the clamp runs on focus; `scroll_off` is still applied on cursor movement only, like Vim. (#335)
- `"0` now holds the last yank, like Vim, instead of whatever was last yanked or deleted. `yy` on one line, then `dd` on another, then `"0p` puts back the yanked line. Yanks into a named, clipboard or black hole register leave `"0` alone, and `"0` is saved across restarts with the other numbered registers. `x` and `X` now use the register you give them: `"_x` no longer replaces the unnamed register or the system clipboard, and `"ax` and `"Ax` fill or append to `a`. Verified against real Neovim. (#416)
- Control characters in file names, language server text and messages are no longer written to the terminal. A file name or a hover reply with an escape sequence in it could change the window title, write to the clipboard or redraw parts of the screen. They now show as a blank, like control characters in the buffer, and popups stay lined up around them. (#417)
- A Ruby file with a heredoc terminator of 256 characters or more no longer crashes the editor. The Ruby parser stopped the whole process when it saw one, which left the terminal in raw mode and lost unsaved changes. Nevi now builds the Ruby grammar from a newer upstream commit that has the fix, since no release includes it yet. (#419)
- A Markdown file with extremely deep nesting, like a few hundred `>` quote markers on one line or a list nested hundreds of levels, no longer crashes the editor. The syntax parser used to abort the whole process on such a file, which left the terminal in raw mode and lost unsaved changes. Opening it, or previewing it in the file picker, now shows it without syntax highlighting instead, the same way a very large file is shown. (#420)
- Pasting into Nevi no longer runs the pasted text as keys. A paste in Normal mode used to act like typing it, so a pasted `dd` deleted a line and a pasted `:!command` followed by a newline ran that command. Now a paste in Normal mode goes in right after the cursor the way Neovim does it, leaves the cursor at the end of the pasted text, counts as one undo step, and cancels any half-typed command or count first. Visual mode replaces the selection, Insert mode inserts the text exactly as copied without auto-pairs or auto-indent, and `.` repeats it the same way. The `:` and `/` prompts, the finder, the explorer and the rename prompt take the first line and never submit it. Places with no text input, such as the start screen or a confirmation, ignore the paste. A paste never changes a register or the system clipboard. Bracketed paste is now on for the whole session instead of only while mouse support is on, and a paste into the floating terminal can no longer end its own bracket early. (#421)
- The file explorer's add and rename prompts no longer crash on names with accented or other non-ASCII characters. Typing or pasting a name like `café.txt` ended the editor on the character after the `é` and lost unsaved changes, and editing a name like that with the arrow keys, Backspace or Delete could do the same. The prompt now also places its cursor in the right column after wide characters such as `日本語`. (#424)
- Saving a private file, such as an SSH key or a `.env` file only you can read, no longer leaves its new content readable by other users for a moment. Nevi writes the new content to a temporary file next to it first, and that file used to be readable by everyone until the save finished. It is now readable only by you until the file's own permissions are copied over. New files still get the usual default permissions. (#425)
- The files where Nevi remembers your registers, macros, marks, search and command history, recent files and completion picks are now readable only by you, like Neovim's shada file. Yanked or deleted text saved there could be a password or a key, and other users on the machine could read it. Files written by an older Nevi are fixed the next time Nevi saves them, and a new state folder is created readable only by you. (#426)
- Opening something that is not a regular file, like a named pipe or a link to `/dev/zero`, no longer freezes Nevi or fills up memory. A project can contain such an entry, for example a `README.md` that links to `/dev/zero`. Opening it from `:e`, the explorer, a harpoon slot or a language server jump now shows an error that names the path and says it is not a file, and leaves you on the buffer you had. The finder preview, the references list, the git changes preview, LSP renames and the harpoon list skip such entries the same way. `:e` on a directory now gives the same message instead of `Is a directory`. (#431)
- `NEVI_PROFILE=1` now writes its logs to `profile.log` and `finder_profile.log` in Nevi's state folder, `~/.local/state/nevi/` (or `$XDG_STATE_HOME/nevi/`), next to the command history. They used to go to `/tmp/nevi_profile.log` and `/tmp/nevi_finder_profile.log`, where other users on the machine could read them or replace them ahead of time with a link to one of your files, which Nevi would then overwrite. The new files are readable only by you. Old files in `/tmp` are left alone and can be deleted. `:checkhealth` shows the new location. (#436)
- A language server or the Copilot server that sends a broken message header can no longer crash Nevi. A header claiming a huge message size made Nevi try to reserve that much memory up front, which ended the editor and lost unsaved changes, and a header line that never ended kept growing in memory. Nevi now refuses a message over 64 MB or a malformed header and treats the server as stopped, the same as when it exits, and memory only grows with what the server actually sends. (#432)
- A theme file with an accented or other non-ASCII character in a color, like `"#aé123"`, no longer crashes Nevi at startup. Such a color is now ignored like any other invalid color, and that part of the theme uses its default. A color with a `+` in it, like `"+f+f+f"`, is no longer read as a valid color either. (#433)
- The theme picker no longer crashes on a theme whose name has a letter that changes length when lowercased, like the Turkish `İ` in `İx.toml`. Typing a filter in `:Theme` ended the editor and lost unsaved changes. The same kind of letter in a completion item, like `İndex` while typing `i`, could crash the completion preview text and no longer does. (#434)
- Long Japanese, Chinese or other non-ASCII text no longer crashes the completion documentation panel or the explorer search bar. A completion item whose documentation had a long line of text like `日本語` with no spaces ended the editor and lost unsaved changes, and so did typing a non-ASCII search in the explorer that was wider than the sidebar. That text is now cut to fit, counting wide characters as two columns, so it also stays inside the panel's border. (#435)
- Signature help no longer breaks the language server connection on a function with accented or other non-ASCII characters in its signature, like `fn 日(x: i32)`. Typing `(` after such a function cut Nevi off from the language server for that file type, so hover, completion and diagnostics stopped working, often with no error and the server still shown as ready. The active parameter is now also underlined in the right place in those signatures. (#437)
- `gx` on Windows no longer runs commands hidden in a URL. Nevi opened links through `cmd`, which treats `&`, `|` and `%VAR%` as shell syntax, so `gx` on a line like `https://example.com/&calc` in a file you opened would start `calc`. Links now go straight to the default browser through `rundll32`, with no shell in between, and the URL reaches it unchanged. macOS and Linux were not affected. (#439)
- A rename from the language server no longer loses edits in files you have open in another buffer or pane. Those files were rewritten on disk while their buffer kept the old text, so the buffer looked unchanged, and saving it put the old name back and dropped the rename for that file. A file open in any buffer now gets the rename in that buffer, as one undo step, and is left unsaved like Neovim does it; the status line says how many other buffers need saving, for example with `:wa`. A file open through a symlink counts as open too, and one opened read-only with `nevi view` is reported as an error and left alone. Files that are not open are still changed on disk, now through the same safe write as a save, so a crash or a full disk midway can no longer leave one cut short, and their permissions are kept. (#440)
- On Windows, every key press was handled twice, Nevi could fail at startup while setting up the keyboard, and leaving the editor could crash. All three are fixed. Windows is still experimental: only a small part of the test suite runs there, and `WINDOWS.md` lists what is known so far. (#422)
- Signature help now closes when the cursor leaves the call, for example with the arrow keys, the mouse or an undo. It used to stay open until a `)` was typed. (#423)
- Copilot ghost text is no longer drawn over a character that is still after the cursor. It showed up one column before the real end of the line. (#423)

### Install And Upgrade

- Nevi now builds on distributions that ship OpenSSL 4, such as Fedora 45. (#429)
- The README's Fedora package list now uses `zlib-ng-compat-devel`, the default zlib on Fedora since version 40, and the Arch notes mention `zlib-ng-compat` too. (#428)

Homebrew users can upgrade after this release with:

```bash
brew update
brew upgrade nevi
```

### Contributors

Thanks to @tmklch for the first Windows fixes and the signature help and ghost
text fixes, @a5ehren for the Fedora and OpenSSL 4 build fixes, and @rayw-lab
for the language server fix for relative paths.

## 0.4.0 - 2026-11-13

Nevi 0.4.0 makes the slow parts fast, closes another long list of Vim gaps,
and reworks most of the popups. On a large project, live grep now shows its
first hit in about 30 ms instead of 5 seconds, the file picker opens without
freezing the editor, and syntax highlighting reparses only what an edit
touched. On the Vim side it adds dot repeat, `Ctrl+a` and `Ctrl+x`, `]p`, `&`,
`g*`, the rest of the `z` scroll family, and macros, registers, and marks that
survive a restart, all checked against real Neovim. Hover, references, code
actions, completion, signature help, and the explorer prompts were redone, and
Swift and Typst join the supported languages.

Existing config files keep working. A few defaults changed:

- The mouse is on by default, so the wheel scrolls the file and a click moves
  the cursor. To select text with the terminal instead, hold its bypass key
  (Option in iTerm2, Shift in most others), or set `mouse = false` under
  `[editor]`.
- Macros, registers, marks, and search history are saved in
  `~/.local/state/nevi/`. The finder's recent-file ranking and the command
  history move there on their next save.
- Opening a file inside a git repository makes the repository root the
  project, for the explorer, harpoon, and the floating terminal.
- Deleting in the explorer takes a single `y`, with no Enter.

PERF.md has the numbers next to 0.3.0.

### Performance

- Live grep applies incoming result batches in about 0.1ms instead of 2.3ms and no longer redoes highlight work for results already on the list, so the finder stays responsive while matches stream in. (#301)
- Typing in the file, buffer, and git changes pickers now computes match highlights only for the rows on screen instead of every match, roughly halving keystroke cost in large projects. (#302)
- Document changes go to the LSP once per input batch instead of once per keystroke, with the serialized text shared with Copilot, so fast input bursts cost one document pass instead of one per key. (#303)
- The file picker no longer blocks the editor while scanning the project. The walk runs on parallel background workers and streams results in as they are found, so the picker opens instantly with a scanning counter, and the walk itself is about 5x faster. (#305)
- Live grep walks and searches files with parallel workers instead of one file at a time. Results are unchanged; only the order files appear in can differ between runs. (#306)
- The full repo git status scan runs in the background instead of blocking startup, saving, focus changes, and opening the explorer. Explorer markers apply when the scan finishes, a frame or two later. Opening a 15k file repo went from about 130ms to about 30ms. (#308)
- Syntax highlighting now reparses incrementally when an edit leaves the file syntactically valid: the edit is applied to the previous tree instead of reparsing the whole file. That covers undo and redo, paste, line deletes, re-indents, and typing inside identifiers, strings, and comments. While the file has a syntax error, such as a half typed statement, the editor still does a full parse, because tree-sitter's error recovery can pick a different tree when it reuses nodes. Buffer switches, reloads, formatter output, and shell files also stay on the full parse. A reparse of an 18k line file after a valid edit went from 43.8ms to 5.4ms, and gg=G on a 2.1k line file that parses cleanly from 8 seconds to about 1.3. Set NEVI_INCREMENTAL_PARSE=0 to force the old full reparse path for every edit. (#309)
- Live grep shows results as it finds them instead of 50 at a time, so a search with only a few hits no longer stays blank until the whole project has been scanned. Searches you type past or close with Escape now stop right away, even partway through a large file, instead of scanning to the end in the background. Like ripgrep, a file is treated as binary once a NUL byte shows up, which keeps binaries without a known extension out of the results, and a matching line that isn't valid UTF-8 no longer hides the rest of that file's matches. On a generated 43k file project, a query with 16 hits showed its first result in under 0.2s instead of 1.7s, typing a long identifier got its final results 1.7s after the last search started instead of 19.6s, and a search closed with Escape stopped within 5ms instead of running for about another 1.5s. (#354)
- The live grep preview no longer freezes the editor on very long lines. It searched the whole selected line for the query on every frame, which took about 30 seconds per frame for a 1.6 MB minified file. Now it only looks at the part on screen, and the frame takes under a tenth of a millisecond. A hit deep in a large file previews about 3x faster, because the lines before it are skipped without being copied: a hit near the end of a 72 MB file loads in about 11ms instead of 32ms. The preview also reads UTF-16 files that start with a byte order mark, which live grep already searched, shows bytes that aren't UTF-8 as replacement characters instead of stopping before the hit, and treats a file with a NUL byte as binary, like live grep does. Tabs and wide characters in the finder preview now line up the way they do in the editor, and the preview's border no longer shifts for line numbers past 9,999 or at its bottom corner. (#355)

### Vim Compatibility

- A count typed before an operator now picks the line for `G` and `gg`, like Vim. `2dG` deletes from the cursor through line 2 instead of to the end of the file, and the same goes for `c`, `y`, and the other operators. A count on both sides multiplies, so `2d2G` goes to line 4. `gu`, `gU`, `g~`, and `gc` now work with `gg` and the other `g` motions such as `g_`: `gUgg` and `gcgg` used to move to the top without changing anything, and `2gUG` and `2gcG` ran to the end of the file instead of stopping at line 2. Verified against real Neovim.
- A jump that lands about half a screen or more past the window now centers the cursor line, like Neovim, instead of leaving it at the edge. Shorter moves still scroll the minimum. Near the end of the file the view keeps the last line on the bottom row instead of showing empty rows, and `k` right after `G` no longer scrolls while the last line is on screen. This applies to `{count}G`, search, marks, undo, `:s`, and every other move, with wrap on or off. A `scroll_off` larger than half the window now keeps the cursor line in the middle, as in Neovim. (#340) Verified against real Neovim.
- `=H`, `=M`, and `=L` now re-indent from the cursor to the top, middle, or bottom line on screen, the same lines `dH`, `dM`, and `dL` delete. They used to count from the top of the file, so `=M` in a scrolled window could re-indent more than a hundred lines above the cursor. `=j` on the last line and `=k` on the first now do nothing, like Vim. Line ranges verified against real Neovim. (#339)
- A file created in Nevi is now saved with a final newline, like Neovim. Text typed into an empty buffer (a new file, an empty file, or one cleared with `dG`) used to be saved without one, and a blank line opened at the end of an empty buffer with `o`, `O`, or Enter disappeared when you left Insert mode. Undo still takes the buffer back to empty, so a file left empty is still saved as 0 bytes. Along the way, `Vp` with a characterwise register now puts the text on its own line, as in Vim, instead of joining it to the next line or leaving the file without a final newline. (#294) Verified against real Neovim.
- `Ctrl+z` now suspends Nevi to the shell in Normal and Visual mode, and `fg` brings it back, like Vim. `:suspend` and `:stop` (`:sus`, `:st`, with or without `!`) do the same. Visual mode is left first, and a pending operator or count is dropped. The terminal is handed back in the state the shell expects, and on return the screen is redrawn at the current window size and files changed on disk are picked up, as after lazygit. Language servers pause along with the editor. Where the shell ignores the stop, as inside a bash `$(...)`, Nevi shows a message instead. (#353) Verified against real Neovim where the snapshot can see it; the suspend itself is pinned by native tests.
- Fixed Normal-mode `Ctrl+c` exiting and discarding unsaved changes. It now cancels pending input or shows quit guidance, matching Neovim. It also closes the `"=` expression prompt, and after `Ctrl+o` in Insert mode it leaves you in Normal mode, like Vim. Ctrl keys now cancel a leader sequence instead of completing a mapping with their letter, in the file explorer too, so `Space` then `Ctrl+c` can't run a `<leader>c` mapping. (#346) Verified against real Neovim.
- Left-click dragging now selects text in characterwise Visual mode. Releasing the mouse keeps the selection for Visual operators, and selections started in Insert mode return to Insert after an operator or Escape. Selection follows wrapped/scrolled text and stays in the pane where the drag began. (#345)
- Macros, named and unnamed registers, global marks, and search history now survive restarts, like Vim's shada. State is stored in `~/.local/state/nevi/state.json`, following nvim's `stdpath('state')` convention, and `$XDG_STATE_HOME` is respected. Macros are saved as readable key notation, so the file can be inspected or hand-edited, and a corrupt file never blocks startup. The frecency database and command history moved to the same directory; data in the old location is found automatically and migrates on its next save.
- Added `&` to repeat the last `:s` on the current line, with a count for that many lines, and `g&` to repeat it on every line. Both keep the flags of the original `:s`, matching Neovim, whose default `&` is `:&&`. Neither is picked up by `.`, same as any `:` command. Along the way, `:s` and `:%s` now leave the cursor on the first non-blank of the last line they changed, as Vim does, instead of where it was. Verified against real Neovim.
- Operators with `j`, `k`, `G`, `gg`, `{n}G`, `H`, `M`, and `L` now work on whole lines like Vim. `dj` deletes the current and next line, `cj` changes them into one line that keeps the first line's indent, and `yj` yanks them linewise; before, these ran characterwise and `dj` left an empty line behind. `dj` on the last line and `dk` on the first do nothing, while `dG` and `dgg` still delete the line they are on. `H`, `M`, and `L` under an operator now count from the lines on screen rather than from the top of the buffer, and reach the true top and bottom lines regardless of scrolloff. `M` on a buffer shorter than the window goes to the middle of the lines shown instead of the last line. Verified against real Neovim.
- Added the special marks `'[` `']` `'<` `'>` and their backtick forms. The change marks bracket the last changed or yanked text: a yank or put brackets the text, an insert runs from where typing began to where it stopped, a delete leaves both marks at the deleted spot, `J` spans the joined line, and undo brackets the restored lines. A freshly opened file is bracketed whole, as in Vim. The visual marks hold the last selection in buffer order, and a linewise selection spans its whole lines. Yanking a selection now also records it for `gv`. Verified against real Neovim.
- Added the rest of the `z` scroll family. `z<CR>`, `z.`, and `z-` work like `zt`, `zz`, and `zb` but also move the cursor to the first non-blank, and all six now take a count that goes to that line first, so `5zt` puts line 5 at the top. With wrap off, `zh` and `zl` scroll the view sideways by a count of columns, `zH` and `zL` by half a screen, and `zs` and `ze` put the cursor column at the left or right edge. The cursor is dragged along to stay visible, as in Vim. Verified against real Neovim where the snapshot can see it; the horizontal offset itself is pinned by native tests. Along the way, relative line numbers, the cursor-line highlight, and the view itself no longer lag one key behind after `gp` of a multi-line register, after cancelling a search with Esc, or after the visual-mode operators. They were drawn from a stale copy of the cursor; every key now refreshes that copy.
- Saving a file opened through a symlink now writes to the link's target and keeps the link, following Vim's `backupcopy=auto` rule. The atomic save used to replace the link itself with a regular file, which quietly disconnected symlinked dotfiles from the repository they point into. A dangling link gets its target created.
- `:new` and `:touch` on a file that already exists now open it, like Vim's `:new file`, instead of truncating it to zero bytes on the way to opening it. New files are still created on disk immediately.
- Added `]p` and `[p`, plus the `[P` and `]P` spellings, to paste with the indent adjusted to the current line. The first pasted line takes the current line's indent and the others keep their indent relative to it; empty lines stay empty and an indent never goes negative. A characterwise register keeps its first line in place and adjusts the lines after it, like Neovim. Works with counts, named registers, undo, and `.`. Along the way, a plain `p` of a multi-line characterwise register now leaves the cursor on the first pasted character like Vim instead of one column to its right. Verified against real Neovim.
- Added the insert-mode `Ctrl+e` and `Ctrl+y` to insert the character below or above the cursor. The match is by screen column, so tabs and wide characters copy what you see under the cursor, and a press with nothing to copy does nothing. The copied character goes into the redo buffer like Vim, so `.` inserts the same text rather than copying again. While the completion popup is open, `Ctrl+y` accepts the selected item and `Ctrl+e` closes the popup. Verified against real Neovim.
- Added the Neovim 0.11 defaults `[<Space>` and `]<Space>` to add empty lines above or below the cursor line, with a count, dot repeat, and one-step undo, and `[b` and `]b` to move through buffers with a count. A key that is waiting for its second half (`[`, `d`, `g`) now keeps the next press, so the Space leader no longer swallows `[<Space>`. Blank lines verified against real Neovim.
- Session persistence now also covers the numbered delete-history registers `"1`-`"9` and the jumplist. After a restart, `"1p` recovers the last session's delete and `Ctrl+o` walks back through its navigation history. Jumps in unsaved scratch buffers stay session-only, and the jumplist is capped at 100 entries like the in-editor list.
- Added `g*` and `g#`, the word searches that also match inside longer words. The plain word goes into the pattern and the history, so `n`, `N`, and `/` then Up all keep the looser match. Verified against real Neovim.
- Added the visual-mode operators `gu`, `gU`, `g~`, `r{char}`, `J`, `gJ`, and `=` on a selection. `r{char}` replaces every selected character, `J` and `gJ` join the selected lines (at least two), and `=` re-indents them. Along the way, the existing `u`, `U`, and `~` on a block selection now change only the block instead of everything between its corners, and all case operators leave the cursor at the start of the selection like Vim. Verified against real Neovim in a new visual oracle category, except `=`, which follows Nevi's own indenter.
- `:q!`, `:wq`, `:x`, `ZZ`, and `ZQ` no longer exit while another buffer still has unsaved changes. Like Vim, they finish with the current buffer (saved or discarded as asked) and then show the first buffer that still needs a write, with the `No write since last change for buffer` message. `:qa!` remains the way to discard everything. `:wq`, `:x`, and `ZZ` in a split now close just that pane instead of exiting the editor. (#316)
- Added `ZQ` to quit without saving, the same as `:q!`, and `Ctrl+^` to switch to the alternate buffer, the one the window showed before the current one. `Ctrl+^` reopens the file if its buffer was closed, and reports "No alternate file" when there is none. `Ctrl+6` works too, since that is the byte most terminals send for `Ctrl+^`.
- Added `Ctrl+a` and `Ctrl+x` to add to or subtract from the number at or after the cursor, with a count. Follows Neovim's default `nrformats=bin,hex`: decimal with a minus sign, `0x` hex, `0b` binary, leading zeros keep their width, hex digits keep their case. Works with `.` and undoes in one step. Verified against real Neovim in a new oracle category.
- A count before `i` or `a` now repeats the typed text like Vim, so `3ix<Esc>` gives `xxx`. `I`, `A`, `o`, and `O` already did this; the count is now set in one place for all six. (#296)
- `*` and `#` now search for the whole word only, like Vim's `\<word\>`, so `*` on `abc` no longer stops inside `abcdef`. Everything that reuses the pattern follows along: `n`, `N`, `gn`, `gN`, the highlights, the match counter, and an empty `/` prompt. The pattern also goes into the search history, so `/` then Up recalls it. Typing `\<` and `\>` in a search works the same way; plain patterns still match inside words. (#310)
- Search now anchors at the position where `/` or `?` was pressed, like Vim. Every keystroke evaluates the whole pattern from that origin instead of chasing the cursor around, so editing the pattern with backspace cannot land on an earlier match than Vim would. Escape cancels back to the original cursor and view, and a pattern with no match leaves the cursor where the search started.
- Repeating a search with an empty prompt (`/` or `?` then Enter) now moves off a match under the cursor instead of standing still, and it updates the direction that `n` and `N` follow, so `n` after `?` and Enter keeps searching backward.
- `n` and `N` now take a count, so `3n` jumps three matches ahead.
- `O` in Visual-block mode now swaps corners the way Vim does. On a block that covers a short or empty line, the cursor could end up past the end of that line. (#399) Verified against real Neovim.
- `gN` now leaves the cursor on the start of the selected match like Vim. It used to sit on the end, same as `gn`.
- Extended Vim oracle coverage to the search family: `/`, `?`, `n`, `N`, `*`, `#`, `gn`, `gN`, and the search prompt editing keys (`Backspace`, `Ctrl+w`, `Ctrl+u`, `Ctrl+b`, `Ctrl+e`, `Ctrl+r`, history recall with `Up`), all verified against real Neovim and tracked in `PARITY.md`.
- Fixed the quote text objects (`i"`, `a"`, `i'`, `a'`, `` i` ``, `` a` ``) doing nothing when the cursor sits before the first quote. They now seek forward on the line, as in Vim, so `ci"` works from the start of the line.
- Fixed `a"` and friends not spanning surrounding whitespace. They now take the trailing whitespace after the closing quote, or the leading whitespace when there is none trailing.
- Fixed `ip` and `ap` on a blank line operating on the next paragraph instead of the blank lines themselves, and `ap` after a paragraph now takes all trailing blank lines instead of just one.
- Extended Vim oracle coverage to macros (record, replay, `@@`, counts), the register family (named, append, black hole, `"0`, `".`), insert-mode editing keys (`Backspace`, `Ctrl+w`, `Ctrl+a`, `Ctrl+r`, `Ctrl+[`), and the visual-mode basics including `gv`, all verified against real Neovim and tracked in `PARITY.md`.
- Extended Vim oracle coverage with a dedicated text-objects category: words, WORDs, all quote styles, all bracket pairs and their aliases, paragraphs, sentences, and tags, verified against real Neovim and tracked in `PARITY.md`. Also fixed the oracle harness dropping Vim's `<lt>` notation on the Neovim side.
- Added insert-mode `Ctrl+v` (and its `Ctrl+q` alias) to insert the next key literally, so `i` `Ctrl+v` `Ctrl+y` puts the raw `0x19` byte in the file like Vim instead of typing `vy`. The literal key bypasses auto-pairs and insert-mode remaps, and a literal `Tab` inserts a real tab character even with space indentation. Unhandled control chords in insert mode no longer type their bare letter; like Vim they now do nothing. Verified against real Neovim in the oracle suite. (#281)
- The mouse now works like nvim with `mouse=nvi`: the wheel scrolls the file instead of the terminal scrollback, targeting the pane under the pointer, 3 lines per tick. Horizontal wheel scrolls 6 columns with wrap off. Left click focuses a pane and moves the cursor (insert mode stays insert, a plain click drops visual mode), the wheel and clicks also drive the explorer selection, and the wheel scrolls the finder and markdown previews. On by default; `mouse = false` under `[editor]` or `:set nomouse` / `:set mouse=` turns it off, which also makes `mouse` the first option `:set` actually applies. While captured, terminal-native selection needs the terminal's bypass key (Option in iTerm2, Shift elsewhere). (#274)
- Added `Ctrl+e` / `Ctrl+y` to scroll the view one line (or a count of lines) without moving the cursor until it would leave the screen. Verified against real Neovim in the oracle suite, including the scrolloff edge cases at the top and bottom of the file.
- `cw` and `cW` now follow Vim's special case (`:h cw`): on a non-blank they change only up to the end of the word, leaving the trailing whitespace in place, and on the last character of a word they change just that character. On whitespace they still behave like `dw` plus insert. (#272)
- Added the method motions `[m`, `]m`, `[M`, and `]M`. They jump between tree-sitter function boundaries instead of using Vim's brace heuristic, so they land on real functions and methods in Rust-style code. They work with operators (`d]m`, `y[m`) and counts, and do nothing in files without tree-sitter support.
- Added dot repeat. `.` replays the last change at the cursor: operators with motions, character edits, insert sessions with their typed text, joins, pastes, and replace mode. A count replaces the change's original count (`3.`), the new count is remembered for the next repeat, and one `u` reverts a whole repeated change. Changes made through visual mode are not repeated yet.
- Fixed `w` and `W` at the last word of the buffer. They jumped to column 0 of the last line instead of stopping on the buffer's last character, and `dw` there deleted one character short of the word end.
- Extended Vim oracle coverage to paragraph and sentence motions, counted `G`, `-`, local marks, the jump and change lists (`Ctrl+o`, `Ctrl+i`, `''`, `g;`, `g,`, `'.`, `'^`), and `gi`, all now individually tracked in `PARITY.md`.
- Fixed `{` overshooting: from inside a paragraph it jumped past the blank line directly above to an earlier one. It now stops at the nearest blank line, as in Vim.
- Fixed `gi` resuming insert one column left of where the last insert session stopped. It now continues exactly where typing ended, including after `A` at the end of a line.
- Fixed `~` to advance the cursor past the last toggled character, as in Vim.
- Extended Vim oracle coverage to the editing core: the case operators (`gu`, `gU`, `g~` and their line forms), `~`, `X`, `s`, `S`, `gp`, `gP`, `J`, and `gJ` are now verified against real Neovim and individually tracked in `PARITY.md`.

### Interface

- References (`gr`) show each hit's line of code with the symbol highlighted, laid out like a live grep row, instead of a bare `main.go:33:2`. Files that aren't open are read once when the list opens (up to 50 small files). The title names the symbol and the count. Code actions are numbered: `1` to `9` apply that action right away, and each row has a short tag for its kind, such as `fix`, `extract`, or `imports`. Both popups now use the theme's popup colors instead of fixed ones, and their key hints moved from the status line into the bottom border.
- The hover popup (`K`) shows the symbol's signature in its top border and renders the docs instead of printing raw markdown: headings stand out, links show just their text (`[os.Stdout]` reads os.Stdout), and paragraphs reflow to the box instead of being cut off with `…`. Code in the docs is highlighted for its own language instead of with Rust keywords. When the docs don't fit, the bottom border shows the page, such as `1/3 · Ctrl-d more`, and `Ctrl+d` / `Ctrl+u` turn the page; any other key still closes it. Nevi now asks language servers for markdown hovers instead of plain text, and the reply is formatted once when it arrives instead of on every frame. Markdown preview links written as `[Name]` no longer drop the closing bracket and the character after it, and its text rows keep the popup background.
- The explorer shows the project once, in its header, with the git branch next to it, instead of a header and then the same folder again as the first row. The header is still the root: `gg` selects it, and `a` there still creates at the top level. `?` in the explorer now opens a small card with the everyday explorer keys, read from your keymap, and the next key closes it. `:Keymaps` still lists everything.
- The explorer's create, rename and delete prompts open in a small box right under the selected row (above it near the bottom of the list), instead of on the last line of the sidebar. Create and rename show the folder the name goes in. Delete asks in red, names the file or folder, and says what is lost, such as unsaved changes. It now takes a single key: `y` deletes and `n` or `Esc` keeps, with no Enter.
- Live grep rows draw their `path:line:` in the line-number gray, so the code you searched for stands out. A line cut at the right edge now ends with `…`, unless that last cell is needed to keep the match whole.
- Errors on the command line now look like errors: they use the theme's error color and start with a cross (`!` in the minimal style), and they say what failed in plain words, such as "Couldn't delete notes.txt: ..." instead of "Error: ...". Command errors keep Vim's `E:` text and get the error color. Warnings use the warning color, and info messages such as `"file" written` are unchanged. A message too long for one line has the home folder shortened to `~` and the middle of long paths left out, instead of running off the screen. When the language server for the current file fails to start or stops, the command line says so, for example "gopls didn't start: ...  ·  :checkhealth".
- The diagnostic message on the command line no longer crashes Nevi when a long message is cut in the middle of a non-ASCII character.
- The search match under the cursor now has its own color (bold, orange in the bundled themes), so after `n` you can see which match you are on. Themes set it with `current_bg` and `current_fg` under `[ui.search]`; themes without them keep using the match colors. The statusline counter is now a small badge in the match colors.
- Text right after something bold, such as bold keywords in the gruvbox theme, is no longer drawn with a double underline. Bold was turned off with a code most terminals read as double underline.
- In a split, the panes you are not in now fade their text toward the background, so the focused pane stands out. They also keep relative line numbers, counted from their own cursor, instead of switching to absolute numbers.
- The completion menu shows a kind icon for each item (functions, fields, structs, and so on) instead of a single letter. The minimal style keeps the letters. The letters you typed are highlighted in each label, like the finder. Long labels and details with non-ASCII text no longer crash the menu when they are cut to fit.
- Signature help shows up again when you type `(` or `,` in a call. The request went out before the server had the new text, so servers like gopls answered with nothing. The popup now uses the theme's colors instead of fixed dark ones, and the argument you are typing is underlined.
- The LSP mark next to the language name in the statusline now shows the server's real state. It used to show a check whenever any LSP message existed, including "no server" at startup and a server that failed to start. Now it is blank when the file has no language server, a spinner while the server starts or indexes, a check once it is ready, and a red cross (`!` in the minimal style) when it fails to start or crashes. Request errors and server log lines no longer change it. The statusline also reads GREP instead of FINDER while live grep is open.
- The command line no longer shows the cursor line's diagnostic while you type in insert or replace mode. The message was about the half-typed line, so it flashed errors like `undefined: fmt.Pr` on every keystroke. It comes back when you leave insert mode.
- Opening the finder with a leader key, such as `<leader>ff` or `<leader>fg`, no longer leaves the key sequence (`<leader>f`) on the command line while the finder is open. With the leader popup on, the rows it covered no longer turn the terminal's background color under the finder. The finder's first frame now redraws the editor behind it once.
- Live grep rows now fit the finder instead of losing the match off the right edge. When a row is too long, folders shrink to their first letter, starting from the top, only as far as needed to keep the match on screen, like Vim's `pathshorten()`. If that isn't enough, the text before the match is cut instead, and the selected row's full path is shown above the query. A match far into a long line now shows too (rows used to stop after the line's first 100 characters), and rows with wide characters such as Japanese or Chinese text no longer run past the finder's border, in every picker. (#351)
- Added `nevi --help` and `nevi -h`. They print the usage for the plain, `view`, `diff`, and `pick` forms and exit. Before this, `--help` was taken as a filename and opened an empty buffer called `--help`.
- Completion, hover, signature help, code action, and diagnostic popups now open next to the cursor's real screen row when soft wrap is on. They used to count buffer lines instead of screen rows, so in a narrow split with wrapped lines above the cursor the completion menu could open on top of the line being typed. The cursor and every popup now share one screen position calculation. (#333)
- `:rename` and `:mv` now refuse a destination that already exists instead of silently replacing it. A case-only rename such as `Notes.txt` to `notes.txt` still works on case-insensitive filesystems.
- The `:Keymaps` cheatsheet caught up with the editor. It had quietly stopped being updated in June and was missing everything added since: the method motions, section and unmatched-bracket motions, `gm`, `go`, `s`, several window and terminal session keys, and more. A new test now fails whenever a key documented in KEYBINDINGS.md is missing from the cheatsheet, so it cannot drift again.
- Rich mode no longer draws the `~` column on rows past the end of the buffer, like Vim's `fillchars=eob:' '`. Minimal mode keeps the tildes.
- The statusline now shows a `[3/12]` match counter on the right side after a search (`/`, `?`, `n`, `N`, `*`, `#`), in both rich and minimal layouts. It clears together with the search highlights when the cursor moves.
- Unified the remaining floating windows under the rich chrome. The leader/which-key popup and the command suggestions/history popup are now rounded-corner boxes with icon border titles and right-aligned key hints, and the command popup marks the selected row with the finder's accent bar instead of `>`. The floating terminal's corners now come from the shared glyph table (square in minimal mode, matching the finder) and its title carries a terminal icon. Minimal mode keeps the previous flat headers throughout.
- Added a start screen. Launching `nevi` with nothing to edit now shows recent files with their project names, harpoon pins, startup time, and key hints; `1`–`9` opens the numbered recent file and `h` + `1`–`9` jumps to that harpoon slot. Recently opened files persist to `~/.local/state/nevi/recent_files.json`, alongside the other shada-lite state. The screen goes away as soon as a real buffer, an edit, or a mode change happens, and costs nothing after that.
- Opening a file now scopes the project to its repository root (nearest ancestor with `.git`) instead of the file's own directory. Harpoon pins land in one `.nevi/harpoon.json` at the repo root regardless of which file you opened, and the explorer and floating terminal start at the repo root too. Outside a repository the old parent-directory behavior is unchanged.
- Added an optional bufferline. With `bufferline = true` under `[editor]` (default off), a tab strip on the top row lists every open buffer by file name (with as many parent folders as it takes to tell apart two files with the same name, such as `editor/mod.rs` and `terminal/mod.rs`), highlights the buffer shown in the active pane, and marks unsaved buffers with the same modified glyph the statusline uses. The strip is derived from the buffer list, so opening, closing, and `:bd` update it immediately, and navigation stays on the existing `]b`/`[b` and `:bn`/`:bp`. When enabled, buffer text starts one row lower to make room, in both split orientations.
- Code a language server marks as unnecessary, such as an unused variable or import or a block switched off by `#[cfg]`, is now drawn faded, and deprecated code is drawn struck through with an underline in the warning color. Both keep their syntax colors. A hint that only flags unused or deprecated code no longer adds a gutter sign or an end-of-line message, since the fade or strike already shows it; warnings and errors keep theirs.

### Configuration

- Added `sign_column` to `[editor]` with the same values as nvim's `signcolumn`. `auto` shows the two-cell git/diagnostic gutter only while the buffer has something to mark, so a plain file renders flush left like `nvim --clean`. `yes` (the default, unchanged behavior) always reserves it, and `no` hides it. `:set signcolumn=auto` switches it at runtime. Completion, hover, signature help, and code action popups now share the cursor's gutter math instead of their own, so they line up with the cursor whether the sign column or line numbers are on or off, and signature help and code actions now account for the pane's position in a split. (#330)
- Fixed `[ruby]` in `languages.toml` being ignored. Ruby files (`.rb`, `.rake`, `.gemspec`, `.ru`, `.podspec`) resolved to their raw extension instead of the `ruby` key, so formatter and tab width settings never applied. The generated `languages.toml` template now includes a commented Ruby example. (#273)

### Languages And Tooling

- Added Swift support: tree-sitter highlighting, and `sourcekit-lsp` as the language server.
- Added Typst support: highlighting, and `tinymist` as the language server. Code blocks inside a document are not highlighted yet.

### Fixed

- Compiler errors from rust-analyzer never updated after saving. Nevi didn't tell the language server when a file was written, and rust-analyzer only runs `cargo check` when it hears about a save, so the errors shown were the ones from startup until you restarted. Every write of the current file (`:w`, `Ctrl-S`, `:wa`, autosave, and format on save) now notifies the server, so errors appear and clear after each save.
- `format_on_save` only applied to `:w`. `Ctrl-S`, `:w!`, and the write-and-quit commands saved without formatting, and `:wa` used only the `languages.toml` formatter. Now `:w`, `Ctrl-S`, `:w!`, and `:wa` all use the `languages.toml` formatter when there is one and the language server otherwise. `:wq`, `:x`, `ZZ`, and `:wqa` use only the `languages.toml` formatter, so quitting never waits on a language server. `:w path` and autosave still save without formatting, `!` still only means overwrite the file even if it changed on disk, and read-only buffers are never formatted. A file with no language server is saved as is, and a save no longer leaves the file unwritten when the language server isn't ready. (#255)
- Renaming a Swift argument label with `<leader>rn` renamed the function instead. The rename prompt now asks the language server what it is renaming before it opens, like Neovim, so on a label it starts with the full name, such as `makeSUT(preferredCountry:)`, and you edit the label inside it. `:rn` with no name works the same way. Servers that don't answer that request still get the word under the cursor, and when the server says there is nothing to rename at the cursor, Nevi shows a message instead of opening the prompt. (#385)
- The file explorer could delete the whole project. The project folder is the first row, and `d` then `y` on it removed the folder and everything in it, with nothing sent to the trash. Rename, delete, copy, and cut now refuse that row with a message. Pasting a folder inside itself is also refused; a copy used to keep copying the folder it had just created until the path grew too long.
- A carriage return inside a line, typed with `Ctrl+v` `Enter` or already in the file, split that line in two on screen. Motions and line numbers counted a line the file doesn't have, and `Ctrl+u` in Insert mode after one could crash Nevi. Form feeds, vertical tabs, and the Unicode line break characters U+0085, U+2028, and U+2029 did the same, and also shifted syntax highlighting down a line below them. Now only a line feed ends a line, as in Vim, and those characters stay inside their line. A file with old Mac line endings (CR only) opens as one long line, like it does in Vim. (#297) Verified against real Neovim.
- Pressing `.` after an insert that used `Ctrl+o` could crash Nevi. The text typed after the `Ctrl+o` command was replayed as Normal-mode commands, so a typed `.` repeated itself until the stack overflowed, and other text could run as edits. `.` now follows Vim: the insert before `Ctrl+o` and the command it runs are changes of their own, and text typed afterwards is repeated as an insert at the cursor. A macro that calls itself, like `qa@aq`, overflowed the stack too. It now stops after 32 nested calls with a message and its changes are undone; Vim keeps going until a command in the macro fails, which Nevi does not detect yet. (#338) The `.` behavior is verified against real Neovim.
- After `:bd`, highlighting and `=` could keep using the closed buffer's syntax tree when the two buffers happened to share a version number. Closing a buffer now reparses the one that becomes current. (#309)

### Documentation

- Reorganized the docs on GitHub. The README is now a short front door with a table of contents, one install section, a six-command quick start, a table of every file Nevi reads or writes, and a troubleshooting section. New `CONFIGURATION.md` documents every config option, keymap action, and formatter setting in one place (#207), and new `CONTRIBUTING.md` walks through adding a keybind: the oracle case, the coverage entry, the docs that tests check, and the PR checklist. Keybind customization moved from `KEYBINDINGS.md` to `CONFIGURATION.md`, and the command tables gained the ex commands they were missing. A Vim parity issue template asks for exactly the fields an oracle case needs.
- Added `PERF.md`, a table of how fast Nevi is release to release. Every row comes from a benchmark in the repository, with the command to run them yourself.

### Install And Upgrade

- Added a Nix flake. `nix run github:anthonyamaro15/nevi` runs the editor without installing it, and `nix develop` opens a dev shell with the Rust toolchain and the libraries Nevi links against.

Homebrew users can upgrade after this release with:

```bash
brew update
brew upgrade nevi
```

### Contributors

Thanks to @beatrupp for Swift and Typst support and for cleaning up the
duplicated command names, @francesco-gaglione for the bufferline and its
labels for files with the same name, and @frisoft for the Nix flake.

## 0.3.0 - 2026-08-25

Nevi 0.3.0 rebuilds the statusline, finder, and explorer, closes a long list of
Vim compatibility gaps, and adds PHP and shell language support.

Existing config files keep working. The one thing to know before upgrading is
that the new interface is on by default. Set `[ui] style = "minimal"` in
config.toml if you want the 0.2.0 appearance back.

### Interface

- Rebuilt the statusline from mode-colored segments. It now shows the git branch and diff stats, diagnostic counts, an LSP activity indicator, and a Vim-style `Top` / `Bot` / percent ruler. SEARCH mode has its own badge color.
- Gave the finder rounded corners, icon border titles, per-filetype devicons in both the result list and the preview title, and an accent bar on the selected row.
- Gave the explorer the same accent bar, tinted file names by git status, dot markers on changed files, and a folder icon in the header. Files and folders now carry diagnostic badges, so a folder containing an error reports the count without being expanded.
- Buffer gutter diagnostic signs use Nerd Font glyphs.
- Added `[ui] style`, which takes `rich` (the default) or `minimal`. Minimal keeps the 0.2.0 appearance: plain ASCII statusline, square finder corners, two-letter file chips, explorer letters, and `● ▲ ■ ○` gutter signs. Configs that already set `use_nerd_font_icons = false` get minimal automatically.
- Added an optional `[ui.statusline] section_bg` theme key for the middle statusline segments. It falls back to `cursor_line`, so existing themes need no changes.
- Added a bundled `github-light` theme.
- Moved the raw LSP status string out of the statusline. `:checkhealth` reports it instead, along with the active UI mode and a Nerd Font glyph probe.
- Fixed statusline width math to account for double-width characters. Filenames containing CJK text were pushing the right-hand segments out of alignment.
- Fixed the hover, completion, diagnostic, and finder popups ignoring theme colors, which left them unreadable on light themes.
- Fixed the floating terminal drawing partial frames.

### Vim Compatibility

- Added the motions `g_`, `|`, `gM`, `gm`, `go`, `[[`, `]]`, `][`, `[]`, `[{`, `]}`, `[(`, and `])`.
- `j` and `k` now keep the preferred column across short and blank lines, matching Vim's `curswant`. After `$`, vertical motion sticks to line ends.
- Fixed `J` and `gJ` on the last line quietly deleting the file's trailing newline. Both are now a no-op, as in Vim.
- Files without a final newline gain one on load and on save, matching Neovim's `fixendofline` default. This also fixes the cursor landing on a phantom line when opening a line at the end of a file.
- Fixed `r`, counted `r`, and `R` replace mode to match Vim, including multibyte characters, line boundaries, and undo and redo of counted replaces.
- Fixed counted `o` and `O`, `I` and `A` insert positioning, the editing operators, and linewise edits in new files to match Neovim.
- Fixed page scrolling and the screen position motions `H`, `M`, and `L`. They were ignoring the active pane's row count and mispacking the last screen of a wrapped buffer.

### Languages And Tooling

- Added PHP support.
- Added shell support: tree-sitter highlighting for `.sh`, `.bash`, and `.zsh`, the common rc and profile names (`.bashrc`, `.bash_profile`, `.zshrc`, `PKGBUILD`, and similar), and shebang detection for scripts without an extension.
- Added `[lsp.servers.shell]` for `bash-language-server`, using the same config shape as Go and Ruby.
- `:Format` now runs the external formatter configured in `languages.toml` when the current language has one, and falls back to the LSP otherwise.
- Added `:Macros` and `:MacroEdit` for reviewing and editing recorded macros.
- Fixed clipboard support on Wayland.

### Parity And Testing

- Added `PARITY.md`, a scoreboard generated from the same inventories the test suite enforces, so it cannot drift from what is actually verified. It currently reports 329 keybinds implemented and 39 planned.
- Added a keybind coverage inventory mapping every default keybind to the test that protects it, plus a check that the documented keybinds and the inventory agree.
- Added a key-sequence fuzz harness and a guard against pane state falling out of sync.
- Extended Vim oracle coverage to WORD motions, find-char motions, matching brackets, and the display-line motion family. CI now pins the Neovim version used for parity checks.

### Performance

- Shebang detection reads at most the first 256 characters of the first line instead of copying the whole line, which matters on minified and generated files.

### Contributors

Thanks to @krawitzzZ for shell highlighting and LSP support, the external
formatter in `:Format`, Wayland clipboard support, and the first-line
allocation fix.

### Install And Upgrade

Homebrew users can upgrade after this release with:

```bash
brew update
brew upgrade nevi
```

## 0.2.0 - 2026-07-07

Nevi 0.2.0 is a feature and performance release focused on making the editor
feel faster, safer, and easier to adopt.

### Highlights

- Added damage-aware partial rendering for common cursor movement and edit paths.
- Improved long-line and large-file responsiveness, including clearer large-file mode visibility.
- Added render regression coverage and a frame budget guard to catch future UI regressions earlier.
- Added an in-memory `:FlightRecorder` / `:WhySlow` performance report for debugging latency.
- Added Vim oracle parity coverage and macOS/Linux CI validation.
- Added labeled jump navigation with `:Jump` and `<Space>j`.
- Added Swiss-army CLI modes: `nevi view`, `nevi diff`, and `nevi pick`.
- Added previewed project-wide replace with an explicit apply step.
- Added `:ToolInstall`, `:ConfigDefaults`, and expanded `:checkhealth` reporting.
- Added Go and Ruby language support.
- Added more Vim/Neovim-compatible keybindings, including window movement/resizing, visual block insert/append, `ZZ`, and normal-mode Enter motion.
- Improved Homebrew, Linux/source install, and update documentation.

### Performance

- Partially repaint only affected editor rows for many normal and insert-mode operations.
- Limit search highlights and labeled-jump scans to visible rows.
- Optimize long-line rendering for minified and very wide files.
- Throttle LSP status redraws and hide benign LSP request errors.
- Add input event coalescing coverage to guard responsiveness.

### Safety And Diagnostics

- Guard saves against overwriting files changed externally on disk.
- Open health, config defaults, and generated reports in read-only buffers.
- Add keymap health checks and external tool checks.
- Add project replace safeguards for preview/apply workflows.

### Install And Upgrade

Homebrew users can upgrade after this release with:

```bash
brew update
brew upgrade nevi
```

If installed with the fully qualified formula name:

```bash
brew upgrade anthonyamaro15/nevi/nevi
```

Verify the installed version:

```bash
nevi --version
```

## 0.1.0 - Initial Release

- Initial public release of Nevi.
