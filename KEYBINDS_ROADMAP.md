# Keybind Roadmap

Nevi aims for full vim/neovim keybind compatibility. Defaults follow Neovim, and
keybinds are configurable — sensible defaults out of the box, overridable to your
own taste.

**Status: 374 keybinds implemented, 153 planned Vim/Neovim parity defaults.**

The Status line above is the hand-maintained source that the parity report
reads to build [PARITY.md](PARITY.md). When a planned keybind lands, remove it
from the tables below, adjust both numbers, and regenerate the scoreboard with
`NEVI_UPDATE_PARITY=1 cargo test parity_report`. The planned number counts every
key and every Ex command listed under [Planned](#planned), each once.

This file tracks what's **planned** (not yet implemented). For the full list of
keybinds that already work, see [KEYBINDINGS.md](KEYBINDINGS.md). This list comes
from a full audit against Vim/Neovim's default keybinds, so an empty roadmap
means "no known missing default" — if a default is absent from both documents,
that is a bug in the audit, not a silent omission.

> **Missing a keybind?** If you do not see a keybind you want to use, or you
> notice one that is missing, please [open an issue](https://github.com/anthonyamaro15/nevi/issues)
> and tell me which one your hands reach for — or grab one from the list below and
> send a PR. Contributions are very welcome.

---

## Planned

The defaults below should behave like Vim/Neovim out of the box. Users can still
override them through configuration, but the shipped/default keybind behavior should
remain Vim-compatible unless Nevi intentionally documents a difference.

The groups follow the sections of [KEYBINDINGS.md](KEYBINDINGS.md): Editor, LSP,
Commands and Config, then the larger feature areas that need new infrastructure.

**Suggested priority.** There is no usage telemetry for Vim keybinds, so this
ordering leans on the common proxies (vimtutor and cheat-sheet staples, what
Neovim itself promotes to a default, plugin popularity like vim-unimpaired) and
on what Nevi users actually ask for in issues — user reports move a key up
immediately. The ones most hands reach for first:

1. Ranges on the command line, starting with `:` from visual mode
   (`:'<,'>s/a/b/`) and `:{range}s`. One range parser unlocks most of the
   [line commands](#ranges-and-line-commands) below.
2. The named keys: `Home`, `End`, `PageUp`, `PageDown` and `Del` in normal and
   insert mode. People who are new to Vim press these first.
3. The uppercase operators in visual mode: `Y`, `D`, `X`, `C`, `R`, `P`.
4. `gq` / `gw`.
5. The small single keys: `_`, `@:`, `Q`, `Ctrl+g`, and the missing `Ctrl+w`
   window keys. Each is a small, self-contained change.
6. Among the larger areas, folds and quickfix before tabs and tags.

### Editor

#### Normal Mode

| Keybind | Planned behavior |
|---------|------------------|
| `_` | Move to the first non-blank of the line, `[count] - 1` lines down. Also a linewise motion for operators (`d_`, `c_`) |
| `Ctrl+g` | Show the file name, modified state and cursor position |
| `g Ctrl+g` | Show the cursor position in words, characters and bytes |
| `Home` / `End` | Same as `0` / `$` |
| `Ctrl+Home` / `Ctrl+End` | Same as `gg` / `G` |
| `PageUp` / `PageDown` | Same as `Ctrl+b` / `Ctrl+f` |
| `Del` | Same as `x` |
| `Insert` | Same as `i` |
| `Backspace` | Same as `h` |
| `Ctrl+n` / `Ctrl+p` | Same as `j` / `k` |
| `Ctrl+Left` / `Ctrl+Right` | Same as `b` / `w`, also with `Shift`. Today they move one column |

#### Editing

| Keybind | Planned behavior |
|---------|------------------|
| `U` | Undo all latest changes on the last changed line |
| `g-` | Go to older text state (undo over time) |
| `g+` | Go to newer text state |
| `gq{motion}` | Format the lines the motion moves over |
| `gqq` | Format the current line |
| `gw{motion}` | Format like `gq` but keep the cursor position |
| `gww` | Format the current line, keeping the cursor position |
| `!{motion}` | Filter the lines the motion moves over through a shell command |
| `!!` | Filter the current line through a shell command |

#### Insert Mode

| Keybind | Planned behavior |
|---------|------------------|
| `Home` / `End` | Move to the start / end of the line |
| `PageUp` / `PageDown` | Move one screen up / down |
| `Del` | Delete the character under the cursor |
| `Insert` | Switch between insert and replace mode |
| `Ctrl+h` | Delete the character before the cursor, same as `Backspace` |
| `Ctrl+j` | Start a new line, same as `Enter` |
| `Ctrl+Left` / `Ctrl+Right` | Move one word left / right. Today they move one column |

#### Search

These apply while typing a pattern after `/` or `?`.

| Keybind | Planned behavior |
|---------|------------------|
| `Ctrl+g` | Move to the next match without leaving the prompt |
| `Ctrl+t` | Move to the previous match without leaving the prompt |
| `Home` / `End` | Move to the start / end of the pattern |
| `Del` | Delete the character under the cursor |

#### Macros

| Keybind | Planned behavior |
|---------|------------------|
| `@:` | Repeat the last Ex command |
| `Q` | Replay the last recorded macro (Neovim default) |

#### Visual Mode

| Keybind | Planned behavior |
|---------|------------------|
| `:` | Open the command line with the `'<,'>` range filled in |
| `!` | Filter the selected lines through a shell command |
| `Ctrl+a` / `Ctrl+x` | Add to or subtract from the number on each selected line |
| `g Ctrl+a` / `g Ctrl+x` | The same, but each line gets one more than the line above (1, 2, 3) |
| `*` / `#` | Search forward / backward for the selected text (Neovim default) |
| `Y` | Yank the selected lines |
| `D` / `X` | Delete the selected lines |
| `C` / `R` | Change the selected lines |
| `P` | Paste over the selection without changing the register |
| `Home` / `End` | Same as `0` / `$` |

#### Window Management

| Keybind | Planned behavior |
|---------|------------------|
| `Ctrl+w c` | Close the current window |
| `Ctrl+w p` | Go to the previous window |
| `Ctrl+w n` | Open a new window with an empty buffer |
| `Ctrl+w t` | Go to the top-left window |
| `Ctrl+w b` | Go to the bottom-right window |

#### Buffers

| Keybind | Planned behavior |
|---------|------------------|
| `[B` / `]B` | Go to the first / last buffer (Neovim default) |
| `:bfirst` / `:blast` | Go to the first / last buffer |
| `:ls` | List the open buffers with their numbers |
| `:b {n}` | Go to buffer `n`, or to the buffer whose name matches |

### LSP

| Keybind | Planned behavior |
|---------|------------------|
| `[D` / `]D` | Jump to the first / last diagnostic in the buffer (Neovim default) |
| `Ctrl+w d` | Show the diagnostics under the cursor in a float (Neovim default, same as `:DiagnosticFloat`) |

LSP features that are not keybinds, such as server commands and restarting a
server, are tracked as issues under the
[`area:languages`](https://github.com/anthonyamaro15/nevi/labels/area%3Alanguages) label.

### Commands

#### Command-Line Mode

| Keybind | Planned behavior |
|---------|------------------|
| `q:` | Open command-line history in the command-line window |
| `q/` | Open `/` search history in the command-line window |
| `q?` | Open `?` search history in the command-line window |

#### Ranges and Line Commands

Today only `:s` (current line) and `:%s` (whole file) take a range. Most of
this table needs the range parser first.

| Command | Planned behavior |
|---------|------------------|
| `:{range}` | Line ranges before a command: `:5,10`, `:.,$`, `:%`, `:'<,'>`, `:'a,'b`, and `+` / `-` offsets |
| `:{range}s/{pattern}/{replacement}/` | Substitute in the given lines |
| `:{range}d` | Delete lines. `:delete` is used by the file command today (see [Deliberate Deviations](#deliberate-deviations)), so that has to be settled first |
| `:{range}y` | Yank lines |
| `:{range}m {address}` | Move lines |
| `:{range}t {address}` / `:copy` | Copy lines |
| `:{range}j` | Join lines |
| `:{range}>` / `:{range}<` | Indent / dedent lines (counted as two) |
| `:{range}normal {keys}` | Run normal-mode keys on each line |
| `:{range}g/{pattern}/{command}` | Run a command on every matching line |
| `:{range}v/{pattern}/{command}` | Run a command on every line that does not match |
| `:{range}sort` | Sort lines |
| `:r {file}` / `:r !{command}` | Insert a file or a command's output below the cursor |

#### Files and Directories

| Command | Planned behavior |
|---------|------------------|
| `:update` / `:up` | Save only if the buffer was modified |
| `:saveas {path}` | Save under a new name and keep editing that file |
| `:close` | Close the current window |
| `:cd {path}` | Change the working directory |
| `:pwd` | Show the working directory |

#### Other

| Command | Planned behavior |
|---------|------------------|
| `:earlier {n}` / `:later {n}` | Go back / forward in the text state by count or time (counted as two; pairs with `g-` / `g+`) |
| `:help` | Open Nevi's help. `:Keymaps` and `:checkhealth` cover parts of it today |

### Config

Options that can be changed at runtime with `:set`.

| Option | Planned behavior |
|--------|------------------|
| `:set bufferline` / `:set nobufferline` | Show or hide the bufferline for the session ([#357](https://github.com/anthonyamaro15/nevi/issues/357)) |
| `:set ignorecase` / `:set ic` | Ignore case in search patterns |
| `:set smartcase` / `:set scs` | With `ignorecase`, match case when the pattern has an uppercase letter |

### Larger Feature Areas

These are Vim/Neovim defaults, but each likely needs supporting editor
infrastructure rather than just a key handler.

| Area | Planned defaults |
|------|------------------|
| Tabs | `gt`, `gT`, `{n}gt`, `Ctrl+w T`, `:tabnew`, `:tabclose`, `:tabnext`, `:tabprev` |
| Folds | `za`, `zo`, `zc`, `zO`, `zC`, `zM`, `zR`, `zf`, `zd`, `zE`, `zj`, `zk`, `zv`, `zx`, `zn`, `zN`, `zi` |
| Tags / tag stack | `Ctrl+]`, `Ctrl+t`, `:tag`, `:tags` |
| Quickfix list | `:copen`, `:cclose`, `:cnext`, `:cprev`, `:cfirst`, `:clast`, `[q`, `]q`, `[Q`, `]Q` |
| Location list | `:lopen`, `:lclose`, `:lnext`, `:lprev`, `[l`, `]l` |
| Spell checking | `[s`, `]s`, `z=`, `zg`, `zw` (needs a spell engine) |
| Introspection commands | `:jumps`, `:registers`, `:history` |

---

## Deliberate Deviations

These keys exist in Nevi but intentionally do something different from stock
Vim/Neovim. They are not planned for change; they are documented so the
difference is a decision, not an accident.

| Keybind | Nevi behavior | Stock Vim behavior |
|---------|---------------|--------------------|
| `]m` `[m` `]M` `[M` | Tree-sitter function boundaries | Brace-scanning heuristic that misfires in Rust-style code |
| `gI` | LSP go-to-implementation | Insert at column 1 |
| `S{char}` (visual) | Surround the selection | Substitute the selected lines |
| `gd` / `gr` | LSP definition / references | Local declaration / none |
| `Ctrl+n` / `Ctrl+p` (insert) | Navigate the completion popup | Keyword completion |
| `Ctrl+h` `Ctrl+j` `Ctrl+k` `Ctrl+l` | Move to the neighboring window | Cursor left, cursor down, unused, redraw the screen |
| `Ctrl+s` | Save the file | Unmapped. Neovim 0.11 maps it to signature help in insert mode |

Some Ex command names are also taken by a Nevi command:

| Command | Nevi behavior | Stock Vim behavior |
|---------|---------------|--------------------|
| `:delete` / `:rm` | Delete the current file, after a confirmation | `:d[elete]` deletes lines |
| `:new {path}` | Create a file, or open it if it exists | Open a new window with an empty buffer |
| `:n` / `:next`, `:N` / `:prev` | Next / previous buffer | Next / previous file in the argument list |
| `:changes` | Open the changed Git files picker | Show the change list |
| `:grep` | Open live grep | Run `grepprg` and fill the quickfix list |

## Niche Defaults, Noted But Not Planned

Audited and deliberately left off the planned list. If your hands actually
reach for one of these, open an issue and it moves up.

`g?{motion}` / `g??` (ROT13), `ga` (char value), `g8` (UTF-8 bytes), `gF`
(open file at line number), `['` / `]'` / `` [` `` / `` ]` `` (previous/next
lowercase mark), `Ctrl+k` digraphs (insert), the `Ctrl+x` completion sub-mode
(insert; LSP completion covers this), `Ctrl+v` character-code entry
(`<C-v>123`, `<C-v>u1f600`; the literal-next-key form is implemented),
operator-forced motions (`dvj`, `dVj`), and Neovim 0.11's
`gri`/`grn`/`grr`/`gra`/`gO` LSP maps (covered by Nevi's own LSP keys above).

Also noted: `gR` (virtual replace mode), `gh` / `gH` (select mode), `g'` /
`` g` `` (jump to a mark without touching the jump list), `z+` / `z^` (page down
/ up from the window edge), `do` / `dp` (diff mode), `Ctrl+w f` / `Ctrl+w gf` (open
the file under the cursor in a new window), `Ctrl+g u` / `Ctrl+g j` /
`Ctrl+g k` and `Ctrl+@` (insert), the argument list (`[a`, `]a`, `:args`), and
the runtime `:map` family and `:source` (keymaps and settings live in the
config file).

---

*Everything already implemented is documented in [KEYBINDINGS.md](KEYBINDINGS.md).
This roadmap is updated as planned keybinds land.*
