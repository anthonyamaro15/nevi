# Nevi Keybindings

Complete reference for all keybindings in Nevi. If you're familiar with Vim/Neovim, most of these will feel natural.

Every keybinding here works out of the box. To change the leader key, remap
keys, add leader shortcuts, or remap explorer and command-line keys, see
[CONFIGURATION.md](CONFIGURATION.md#keymap).

---

## Table of Contents

- [Normal Mode](#normal-mode)
  - [Basic Movement](#basic-movement)
  - [Word Movement](#word-movement)
  - [Line Movement](#line-movement)
  - [File Movement](#file-movement)
  - [Screen Movement](#screen-movement)
  - [Find Character](#find-character)
  - [Scrolling](#scrolling)
  - [Jump List](#jump-list)
  - [Change List](#change-list)
- [Editing](#editing)
  - [Operators](#operators)
  - [Delete/Change/Yank](#deletechangeyank)
  - [Undo/Redo](#undoredo)
  - [Indent](#indent)
  - [Case](#case)
  - [Join Lines](#join-lines)
- [Search](#search)
- [Marks](#marks)
- [Macros](#macros)
- [Insert Mode](#insert-mode)
- [Replace Mode](#replace-mode)
- [Visual Mode](#visual-mode)
- [Text Objects](#text-objects)
- [Registers](#registers)
- [LSP](#lsp)
- [Surround](#surround)
- [Comment](#comment)
- [Window Management](#window-management)
- [Leader Key Mappings](#leader-key-mappings)
- [Finder/Picker (Telescope-like)](#finderpicker-telescope-like)
- [File Explorer](#file-explorer)
- [Harpoon-like Quick Files](#harpoon-like-quick-files)
- [Start Screen](#start-screen)
- [Commands](#commands)

---

## Normal Mode

### Cancel / Exit Guidance

| Key | Action |
|-----|--------|
| `Ctrl+c` | Cancel pending input; otherwise show quit guidance without exiting |
| `Ctrl+z` | Suspend to the shell, like `:stop`; `fg` brings Nevi back |

### Basic Movement

| Key | Action |
|-----|--------|
| `h` | Move cursor left |
| `j` | Move cursor down |
| `k` | Move cursor up |
| `l` | Move cursor right |

### Word Movement

| Key | Action |
|-----|--------|
| `w` | Move to start of next word |
| `W` | Move to start of next WORD (whitespace-delimited) |
| `b` | Move to start of previous word |
| `B` | Move to start of previous WORD |
| `e` | Move to end of word |
| `E` | Move to end of WORD |
| `ge` | Move to end of previous word |
| `gE` | Move to end of previous WORD |

> **Word vs WORD:** A "word" is letters/numbers/underscores. A "WORD" is anything separated by whitespace. For example, in `foo-bar`, `w` stops at `-`, but `W` jumps over the whole thing.

### Line Movement

| Key | Action |
|-----|--------|
| `0` / `Home` | Move to start of line (column 0) |
| `^` | Move to first non-blank character |
| `_` | Move to first non-blank, [count] - 1 lines down. Acts on whole lines with operators |
| `$` / `End` | Move to end of line |
| `g_` | Move to last non-blank character (count moves lines down) |
| `\|` | Move to column [count] |
| `gM` | Move to middle of the line's text (count is a percentage) |
| `+` / `Enter` | Move to first non-blank of next line |
| `-` | Move to first non-blank of previous line |
| `gj` | Move down by display line when wrap is enabled |
| `gk` | Move up by display line when wrap is enabled |
| `g0` | Move to start of display line when wrap is enabled |
| `g$` | Move to end of display line when wrap is enabled |
| `g^` | Move to first non-blank of display line when wrap is enabled |
| `gm` | Move to middle of the screen line |
| `{` | Move to previous blank line (paragraph) |
| `}` | Move to next blank line (paragraph) |
| `[[` | Move to previous section start (`{` in column 0) |
| `]]` | Move to next section start (`{` in column 0) |
| `[]` | Move to previous section end (`}` in column 0) |
| `][` | Move to next section end (`}` in column 0) |
| `[{` | Move to previous unmatched `{` (out of the enclosing block) |
| `]}` | Move to next unmatched `}` (out of the enclosing block) |
| `[(` | Move to previous unmatched `(` |
| `])` | Move to next unmatched `)` |
| `[m` | Move to previous method/function start |
| `]m` | Move to next method/function start |
| `[M` | Move to previous method/function end |
| `]M` | Move to next method/function end |
| `(` | Move to previous sentence |
| `)` | Move to next sentence |

The method motions `[m` `]m` `[M` `]M` jump between tree-sitter function
boundaries (functions and methods of the current language) instead of using
Vim's brace-scanning heuristic, so they land on real functions in Rust-style
code rather than on `if` braces. In files without tree-sitter support they do
nothing.

### File Movement

| Key | Action |
|-----|--------|
| `gg` | Move to start of file |
| `G` | Move to end of file |
| `{n}G` | Move to line n (e.g., `50G` goes to line 50) |
| `{n}go` | Go to byte n of the file |
| `%` | Jump to matching bracket `()`, `{}`, `[]` |
| `Ctrl+g` | Show the file name, modified state, line count and how far down the cursor is |
| `g Ctrl+g` | Show the cursor position in columns, lines, words and bytes |

### Screen Movement

| Key | Action |
|-----|--------|
| `H` | Move to top of visible screen |
| `M` | Move to middle of visible screen |
| `L` | Move to bottom of visible screen |

### Find Character

| Key | Action |
|-----|--------|
| `f{char}` | Find character forward on current line |
| `F{char}` | Find character backward on current line |
| `t{char}` | Move till (before) character forward |
| `T{char}` | Move till (after) character backward |
| `;` | Repeat last `f`/`F`/`t`/`T` |
| `,` | Repeat last `f`/`F`/`t`/`T` in reverse |

> **Example:** `fa` moves cursor to the next `a`. `ta` moves cursor to just before the next `a`.

### Scrolling

| Key | Action |
|-----|--------|
| `Ctrl+f` / `PageDown` | Scroll page down |
| `Ctrl+b` / `PageUp` | Scroll page up |
| `Ctrl+d` | Scroll half page down |
| `Ctrl+u` | Scroll half page up |
| `Ctrl+e` | Scroll view down one line (cursor stays put) |
| `Ctrl+y` | Scroll view up one line (cursor stays put) |
| `zz` | Center cursor on screen |
| `zt` | Move cursor line to top of screen |
| `zb` | Move cursor line to bottom of screen |
| `z<CR>` / `z.` / `z-` | Like `zt` / `zz` / `zb`, then move to the first non-blank. All six take a count that goes to that line first: `5zt` puts line 5 at the top |
| `zh` / `zl` | Scroll the view left / right by a count of columns (wrap off) |
| `zH` / `zL` | Scroll the view left / right by half a screen (wrap off) |
| `zs` / `ze` | Scroll so the cursor sits at the left / right edge of the screen (wrap off) |

### Mouse

The mouse works like nvim's `mouse=nvi` (on by default). Turn it off with
`mouse = false` under `[editor]`, or at runtime with `:set nomouse` /
`:set mouse=` (any flags, like `:set mouse=a`, turn it back on).

| Input | Action |
|-------|--------|
| Wheel | Scroll the pane under the pointer 3 lines (cursor stays put) |
| Horizontal wheel | Scroll 6 columns (with wrap off) |
| Left click | Focus that pane and move the cursor there |
| Left click and drag | Select text in characterwise Visual mode; release keeps the selection for `y`, `d`, `c`, and other Visual operators |
| Wheel / click on explorer | Move / set the selection |
| Wheel in finder | Scroll the preview pane |
| Wheel in markdown preview | Scroll the preview |

While the mouse is captured, use your terminal's bypass modifier for native
text selection and scrollback: Option on iTerm2, Shift on most others.

### Jump List

Nevi tracks where you jump from, so you can navigate back and forth.

| Key | Action |
|-----|--------|
| `Ctrl+o` / `{n}Ctrl+o` | Jump to older position (count: that many entries) |
| `Ctrl+i` / `{n}Ctrl+i` | Jump to newer position (count: that many entries) |
| `''` | Jump to the line before the last jump |
| ``` `` ``` | Jump to the exact position before the last jump |
| <code>``</code> | Jump to the exact position before the last jump |

### Change List

Navigate through positions where you made edits.

| Key | Action |
|-----|--------|
| `g;` | Jump to older change position |
| `g,` | Jump to newer change position |
| `'.` | Jump to the line of the last change |
| <code>`.</code> | Jump to the exact position of the last change |
| `'^` | Jump to the line of the last insert |
| <code>`^</code> | Jump to the exact position of the last insert |
| `'[` / `']` | Jump to the first / last line of the last changed or yanked text |
| <code>`[</code> / <code>`]</code> | Jump to the exact start / end of the last changed or yanked text |
| `'<` / `'>` | Jump to the first / last line of the last visual selection |
| <code>`<</code> / <code>`></code> | Jump to the exact start / end of the last visual selection |
| `gi` | Go to last insert position and enter insert mode |

---

## Editing

### Operators

Operators are commands that wait for a motion. For example, `d` (delete) + `w` (word) = `dw` (delete word).

| Operator | Action |
|----------|--------|
| `d` | Delete |
| `c` | Change (delete and enter insert mode) |
| `y` | Yank (copy) |
| `>` | Indent right |
| `<` | Indent left |
| `=` | Auto-indent |
| `gu` | Lowercase |
| `gU` | Uppercase |
| `g~` | Toggle case |

### Delete/Change/Yank

| Key | Action |
|-----|--------|
| `dd` | Delete entire line |
| `D` | Delete from cursor to end of line |
| `cc` | Change entire line |
| `C` | Change from cursor to end of line |
| `yy` | Yank entire line |
| `Y` | Yank from cursor to end of line |
| `x` / `{n}x` / `Del` | Delete character(s) under cursor. `Del` takes no count: typed after a count, it removes the count's last digit |
| `X` / `{n}X` | Delete character(s) before cursor |
| `s` / `{n}s` | Substitute character(s) under cursor |
| `S` / `{n}S` | Substitute entire line(s) |
| `p` / `{n}p` | Paste after cursor |
| `P` / `{n}P` | Paste before cursor |
| `gp` / `{n}gp` | Paste after and leave cursor after pasted text |
| `]p` | Paste after, adjusting the indent to the current line |
| `[p` / `[P` / `]P` | Paste before, adjusting the indent to the current line |
| `gP` / `{n}gP` | Paste before and leave cursor after pasted text |
| `r{char}` / `{n}r{char}` | Replace exactly one/count characters; `Enter` replaces them with one newline |
| `R` / `{n}R` | Enter replace mode; a count repeats the entered replacement text |
| `.` / `{n}.` | Repeat the last change; a count replaces the change's original count |
| `[<Space>` / `]<Space>` | Add an empty line above / below the cursor line, a count adds several |

> **Examples:**
> - `dw` - Delete from cursor to start of next word
> - `d$` - Delete from cursor to end of line
> - `diw` - Delete inner word (the word cursor is on)
> - `ci"` - Change inside quotes
> - `ya(` - Yank around parentheses

### Numbers

| Key | Action |
|-----|--------|
| `Ctrl+a` / `{n}Ctrl+a` | Add 1 (or count) to the number at or after the cursor |
| `Ctrl+x` / `{n}Ctrl+x` | Subtract 1 (or count) from the number at or after the cursor |

> **Note:** Like Neovim's default `nrformats=bin,hex`: decimal numbers with an optional `-`, `0x` hex, and `0b` binary. Leading zeros keep their width (`007` becomes `008`), hex digits keep their case, and the cursor lands on the last digit. Works with `.` and undoes in one step.

### Undo/Redo

| Key | Action |
|-----|--------|
| `u` | Undo |
| `Ctrl+r` | Redo |

### Indent

| Key | Action |
|-----|--------|
| `>>` | Indent current line |
| `<<` | Dedent current line |
| `>{motion}` | Indent with motion (e.g., `>j` indents current and next line) |
| `<{motion}` | Dedent with motion |
| `==` | Auto-indent current line |
| `={motion}` | Auto-indent with motion |

### Case

| Key | Action |
|-----|--------|
| `~` / `{n}~` | Toggle case of character(s) under cursor |
| `gu{motion}` | Lowercase with motion |
| `guu` | Lowercase entire line |
| `gU{motion}` | Uppercase with motion |
| `gUU` | Uppercase entire line |
| `g~{motion}` | Toggle case with motion |
| `g~~` | Toggle case of entire line |

### Join Lines

| Key | Action |
|-----|--------|
| `J` / `{n}J` | Join lines with spaces |
| `gJ` / `{n}gJ` | Join lines without adding spaces |

---

## Search

| Key | Action |
|-----|--------|
| `/` | Search forward |
| `?` | Search backward |
| `n` | Go to next match |
| `N` | Go to previous match |
| `*` | Search word under cursor forward |
| `#` | Search word under cursor backward |
| `g*` / `g#` | Same as `*` / `#` but also match inside longer words |
| `gn` | Search forward and select match |
| `gN` | Search backward and select match |
| `&` / `{n}&` | Repeat the last `:s` on the current line (or n lines), keeping its flags like Neovim's default `&` |
| `g&` | Repeat the last `:s` on every line, keeping its flags |

> **Note:** Search matches literal text and is case sensitive, like Vim with default settings. Regex patterns are not supported yet, with one exception: the word boundary atoms `\<` and `\>` work, so `/\<abc\>` matches `abc` only as a whole word. `*` and `#` search for `\<word\>` like Vim, which is why they skip the word when it sits inside a longer one.

### Search Prompt Editing

While typing a `/` or `?` search prompt.

| Key | Action |
|-----|--------|
| `Ctrl+b` | Move to beginning of search input |
| `Ctrl+e` | Move to end of search input |
| `Home` | Move to beginning of search input |
| `End` | Move to end of search input |
| `Ctrl+w` | Delete word before cursor |
| `Ctrl+u` | Delete from cursor to beginning of search input |
| `Del` | Delete the character under the cursor, or the one before it at the end of the pattern, where it acts like `Backspace` |
| `Ctrl+r {reg}` | Insert register contents |
| `Ctrl+g` | Step to the next match, without leaving the prompt |
| `Ctrl+t` | Step to the previous match, without leaving the prompt |
| `Up` | Navigate to previous search history entry |
| `Down` | Navigate to next search history entry |

---

## Marks

Marks let you save positions and jump back to them later.

| Key | Action |
|-----|--------|
| `m{a-z}` | Set local mark (buffer-specific) |
| `m{A-Z}` | Set global mark (works across files) |
| `'{a-z}` | Jump to line of local mark |
| `` `{a-z} `` | Jump to exact position of local mark |
| `'{A-Z}` | Jump to line of global mark |
| `` `{A-Z} `` | Jump to exact position of global mark |

**Commands:**
- `:marks` - Show all marks in interactive picker
- `:delmarks a` - Delete mark `a`
- `:delmarks a-d` - Delete marks `a` through `d`
- `:delmarks!` - Delete all lowercase marks in current buffer

> **Tip:** Use lowercase marks (`a-z`) for positions within a file, uppercase marks (`A-Z`) for jumping between files.

---

## Macros

Record and replay sequences of commands.

| Key | Action |
|-----|--------|
| `q{a-z}` | Start recording macro into register |
| `q{A-Z}` | Record and append to the macro in the lowercase register |
| `q` | Stop recording (when recording) |
| `@{a-z}` | Play macro from register |
| `@@` | Replay last executed macro |
| `{n}@{a-z}` | Play macro n times |
| `@:` | Repeat the last Ex command |
| `{n}@:` | Repeat the last Ex command n times |
| `Q` | Replay the last recorded macro |
| `{n}Q` | Replay the last recorded macro n times |

> **Example:** `qa` starts recording into register `a`. Make your edits, press `q` to stop. Then `@a` replays it. `5@a` replays it 5 times.

> **Recursive macros:** a macro that calls itself, like `qa…@aq`, stops after 32 nested calls with a message, and its changes are undone. Vim keeps going until a command in the macro fails, which Nevi does not detect yet.

### Macro Lens

View and edit recorded macros as readable key notation instead of re-recording.

| Command | Action |
|---------|--------|
| `:Macros` | Open all recorded macros as notation in a read-only `[macros]` buffer |
| `:MacroEdit {a-z}` | Edit one register's notation in a `[macro-{register}]` scratch buffer; `:w` applies it back to the register (empty content clears it) |

> **Example:** after recording `qa`…`q`, run `:Macros` to see `@a  0f,ci"hello<Esc>j`. Typo in the macro? `:MacroEdit a`, fix the notation like any text, `:w`, and `@a` replays the corrected version. Newlines in the edit buffer are ignored, so long macros can be wrapped; a literal Enter is written as `<CR>`.

---

## Insert Mode

| Key | Action |
|-----|--------|
| `i` | Insert before cursor |
| `a` | Insert after cursor |
| `I` | Insert at first non-blank of line |
| `A` | Insert at end of line |
| `o` / `{n}o` | Open line(s) below; a count repeats the entered line |
| `O` / `{n}O` | Open line(s) above; a count repeats the entered line |
| `gi` | Go to last insert position and enter insert mode |

**While in Insert Mode:**

| Key | Action |
|-----|--------|
| `Esc` or `Ctrl+[` | Exit insert mode |
| `Backspace` | Delete character before cursor |
| `Del` | Delete character under cursor, or join the next line at the end of a line |
| `Home` / `End` | Move to the start / past the end of the line |
| `Ctrl+w` | Delete word before cursor |
| `Ctrl+u` | Delete to start of line |
| `Ctrl+t` | Increase indent of current line |
| `Ctrl+d` | Decrease indent of current line |
| `Ctrl+a` | Insert previously inserted text |
| `Ctrl+r {reg}` | Insert contents of register |
| `Ctrl+o` | Run one normal-mode command, then return to insert |
| `Ctrl+v {key}` or `Ctrl+q {key}` | Insert the next key literally (e.g. `Ctrl+v` `Ctrl+y` inserts the `0x19` control character, `Ctrl+v` `Tab` a real tab) |
| `Ctrl+e` | Insert the character from the line below the cursor, by screen column (with the completion popup open, closes the popup instead) |
| `Ctrl+y` | Insert the character from the line above the cursor, by screen column (with the completion popup open, accepts the selected item instead) |

**Copilot (if enabled):**

| Key | Action |
|-----|--------|
| `Ctrl+l` | Accept visible Copilot suggestion |
| `Alt+]` | Next visible Copilot suggestion |
| `Alt+[` | Previous visible Copilot suggestion |

---

## Replace Mode

Enter replace mode with `R`. Printable characters overwrite existing text and
extend the line when the cursor reaches its end. `Enter` inserts a newline and
keeps replace mode active. During straight-line input, `Backspace` restores
text overwritten in the current session and a count repeats the entered text.
Moving the cursor cancels that restoration and counted replay history.

| Key | Action |
|-----|--------|
| `Esc` or `Ctrl+[` | Exit replace mode |
| `Backspace` | Restore the previous straight-line replacement, or navigate backward after cursor movement |
| `Enter` | Insert a newline and continue replacing |

---

## Visual Mode

| Key | Action |
|-----|--------|
| `v` | Enter character-wise visual mode |
| `V` | Enter line-wise visual mode |
| `Ctrl+v` | Enter block visual mode |

**While in Visual Mode:**

| Key | Action |
|-----|--------|
| `Esc` | Exit visual mode |
| `Ctrl+z` | Exit visual mode and suspend to the shell |
| `0` / `Home` | Extend the selection to column zero |
| `$` / `End` | Extend the selection to the end of the line. A count moves to the count-th line starting at the cursor. In block mode, select to the end of each line |
| `_` | Extend the selection to the first nonblank; a count moves to the count-th line starting at the cursor |
| `d` | Delete selection |
| `D` | Delete selected lines (or from block left edge to line end in block mode) |
| `X` | Delete selected lines (or block in block mode) |
| `c` | Change selection |
| `C` | Change selected lines (or from block left edge to line end in block mode) |
| `R` | Change selected lines |
| `y` | Yank selection |
| `Y` | Yank selected lines (or block in block mode) |
| `p` | Paste over selection |
| `P` | Paste over selection without changing the register |
| `~` | Toggle case of selection |
| `u` / `U` | Lowercase / uppercase selection |
| `gu` / `gU` / `g~` | Lowercase / uppercase / toggle case of selection |
| `r{char}` | Replace every selected character with {char} |
| `J` / `gJ` | Join the selected lines with / without spaces, at least two |
| `=` | Re-indent the selected lines |
| `*` / `#` | Search forward / backward for the selected text |
| `Ctrl+a` / `{n}Ctrl+a` | Add 1 (or count) to the first selected number on each line |
| `Ctrl+x` / `{n}Ctrl+x` | Subtract 1 (or count) from the first selected number on each line |
| `g Ctrl+a` / `{n}g Ctrl+a` | Add the count, twice the count, and so on, skipping lines without numbers |
| `g Ctrl+x` / `{n}g Ctrl+x` | Subtract the count, twice the count, and so on, skipping lines without numbers |
| `o` | Swap to other end of selection |
| `O` | Swap to other corner in visual block mode |
| `I` | Insert before the visual block on each selected line |
| `A` | Append after the visual block on each selected line |
| `>` | Indent selection |
| `<` | Dedent selection |
| `gc` | Toggle comment on selection |
| `S{char}` | Surround selection with character |
| `gv` | Reselect last visual selection (from normal mode) |

---

## Text Objects

Text objects define regions of text. Use them with operators (`d`, `c`, `y`, etc.).

**Inner vs Around:**
- `i` = inner (just the content)
- `a` = around (content + delimiters/whitespace)

| Text Object | Description |
|-------------|-------------|
| `iw` / `aw` | Inner/around word |
| `iW` / `aW` | Inner/around WORD |
| `i"` / `a"` | Inner/around double quotes |
| `i'` / `a'` | Inner/around single quotes |
| `` i` `` / `` a` `` | Inner/around backticks |
| `i(` / `a(` | Inner/around parentheses (`i)` / `a)` work too) |
| `ib` / `ab` | Inner/around parentheses (alias) |
| `i{` / `a{` | Inner/around braces (`i}` / `a}` work too) |
| `iB` / `aB` | Inner/around braces (alias) |
| `i[` / `a[` | Inner/around brackets (`i]` / `a]` work too) |
| `i<` / `a<` | Inner/around angle brackets (`i>` / `a>` work too) |
| `ip` / `ap` | Inner/around paragraph |
| `is` / `as` | Inner/around sentence |
| `it` / `at` | Inner/around HTML/XML tag |

> **Examples:**
> - `ci"` - Change inside double quotes
> - `da(` - Delete around parentheses (including the parens)
> - `yiw` - Yank inner word

---

## Registers

Registers are like named clipboards. Prefix operations with `"{register}`.

| Register | Description |
|----------|-------------|
| `"a` - `"z` | Named registers |
| `"A` - `"Z` | Append to named registers |
| `"+` | System clipboard |
| `"*` | Selection clipboard (same as `+` on macOS) |
| `"_` | Black hole (delete without saving) |
| `"0` | Last yank |
| `".` | Last inserted text |
| `"%` | Current filename |
| `":` | Last command |
| `"#` | Alternate filename |
| `"=` | Expression register |

> **Examples:**
> - `"ayy` - Yank line into register `a`
> - `"ap` - Paste from register `a`
> - `"+y` - Yank to system clipboard
> - `"+p` - Paste from system clipboard
> - `"_dd` - Delete line without saving to any register
> - `"=1+2*3<Enter>p` - Paste evaluated expression result

> **Expression register:** supports arithmetic (`+`, `-`, `*`, `/`, parentheses) and quoted string literals.

---

## LSP

Language Server Protocol features for code intelligence.

| Key | Action |
|-----|--------|
| `gd` | Go to definition |
| `gD` | Go to declaration |
| `gI` | Go to implementation |
| `gf` | Open file under cursor |
| `gx` | Open URL under cursor |
| `gr` | Find references |
| `K` | Show hover documentation (`Ctrl+d` / `Ctrl+u` page through a long one) |
| `gl` | Show diagnostic in floating window |
| `]d` | Go to next diagnostic |
| `[d` | Go to previous diagnostic |
| `[D` / `]D` | Go to the first / last diagnostic in the buffer |

**Via Leader:**
| Key | Action |
|-----|--------|
| `<leader>ca` | Code actions (`1`-`9` apply that one) |
| `<leader>rn` | Rename symbol |
| `<leader>d` | Search all diagnostics |
| `<leader>D` | Show line diagnostic |

---

## Surround

Add, change, or delete surrounding pairs (quotes, brackets, etc.).

| Key | Action |
|-----|--------|
| `ds{char}` | Delete surrounding pair |
| `cs{old}{new}` | Change surrounding pair |
| `ys{motion}{char}` | Add surrounding pair |
| `yss{char}` | Add surrounding pair around current line |

**In Visual Mode:**
| Key | Action |
|-----|--------|
| `S{char}` | Surround selection |

> **Examples:**
> - `ds"` - Delete surrounding double quotes
> - `cs"'` - Change double quotes to single quotes
> - `ysiw"` - Surround word with double quotes
> - `yss)` - Surround entire line with parentheses
> - (Visual) `S]` - Surround selection with brackets

---

## Comment

Toggle comments on code.

| Key | Action |
|-----|--------|
| `gcc` | Toggle comment on current line |
| `gc{motion}` | Toggle comment with motion |

**In Visual Mode:**
| Key | Action |
|-----|--------|
| `gc` | Toggle comment on selection |

> **Examples:**
> - `gcc` - Comment/uncomment current line
> - `gcj` - Comment/uncomment current and next line

---

## Window Management

Split and navigate between windows.

| Key | Action |
|-----|--------|
| `Ctrl+w v` | Split window vertically |
| `Ctrl+w s` | Split window horizontally |
| `Ctrl+w n` | Open a new window with an empty buffer |
| `Ctrl+w q` | Close current window |
| `Ctrl+w c` | Close current window, but never the last one |
| `Ctrl+w o` | Close all other windows |
| `Ctrl+w d` | Show the diagnostics for the cursor line in a floating window, same as `gl` (`Ctrl+w Ctrl+d` does the same) |
| `Ctrl+w w` | Move to next window |
| `Ctrl+w W` | Move to previous window |
| `Ctrl+w p` | Move to the previously used window |
| `Ctrl+w t` | Move to the top-left window |
| `Ctrl+w b` | Move to the bottom-right window |
| `Ctrl+w h` | Move to window on the left |
| `Ctrl+w j` | Move to window below |
| `Ctrl+w k` | Move to window above |
| `Ctrl+w l` | Move to window on the right |
| `Ctrl+w =` | Make all windows equal size |
| `Ctrl+w +` | Increase current split height |
| `Ctrl+w -` | Decrease current split height |
| `Ctrl+w >` | Increase current split width |
| `Ctrl+w <` | Decrease current split width |
| `Ctrl+w _` | Maximize current split height |
| `Ctrl+w \|` | Maximize current split width |
| `Ctrl+w r` | Rotate windows down/right |
| `Ctrl+w R` | Rotate windows up/left |
| `Ctrl+w x` | Exchange current window with next |
| `Ctrl+w H` | Move current window to the far left |
| `Ctrl+w J` | Move current window to the bottom |
| `Ctrl+w K` | Move current window to the top |
| `Ctrl+w L` | Move current window to the far right |
| `Ctrl+h` / `Ctrl+j` / `Ctrl+k` / `Ctrl+l` | Move directly to neighboring windows |

> **Note:** Currently all splits share the same orientation (all vertical OR all horizontal). Mixed layouts like having one vertical split with a horizontal split inside it are not yet supported.

---

## Leader Key Mappings

The leader key is `Space` by default. Press `Space` followed by these keys:
Press `Space` by itself to show available continuations, keep typing to narrow
the popup, or press `Esc` or `Ctrl+c` to cancel.

### Files & Navigation (Telescope-like)

| Key | Action |
|-----|--------|
| `<leader>w` | Save file |
| `<leader>q` | Quit |
| `<leader>e` | Toggle file explorer |
| `<leader>ff` | Find files (fuzzy finder) |
| `<leader>fg` | Live grep (search in files) |
| `<leader>fl` | Find lines in current buffer |
| `<leader>sw` | Search word under cursor |
| `<leader>j` | Labeled jump to visible text |
| `<leader>fb` | Find buffers |
| `<leader>ft` | Theme picker |
| `<leader>tt` | Terminal picker |
| `<leader>tn` | New terminal session |
| `<leader>tj` | Next terminal session |
| `<leader>tk` | Previous terminal session |
| `<leader>tr` | Rename active terminal session |
| `<leader>tx` | Kill active terminal session |
| `<leader>t1` - `<leader>t4` | Jump to terminal session 1-4 |

### Floating Terminal

| Key / Mouse | Action |
|-------------|--------|
| `Ctrl+\` | Toggle the active floating terminal |
| `Ctrl+Shift+T` | New terminal session |
| `Ctrl+Tab` | Next terminal session |
| `Ctrl+Shift+Tab` | Previous terminal session |
| `Ctrl+Shift+W` | Close current terminal session |
| Mouse wheel | Scroll terminal scrollback when the shell app is not using mouse reporting |
| Drag with mouse | Select visible terminal text |
| `y` | Copy the current terminal selection |
| `Ctrl+Shift+C` | Copy the current terminal selection |
| `Cmd+C` | Copy the current terminal selection when the outer terminal forwards the key to Nevi |
| `Esc` / `Ctrl+[` | Clear the current terminal selection |
| Terminal paste (`Cmd+V`, `Ctrl+Shift+V`, or terminal menu) | Paste into the shell; bracketed paste is used when the shell requests it |

> **Note:** Some terminal apps reserve `Cmd+C` for their own native Copy command, so Nevi may never receive that key. Use `y` or `Ctrl+Shift+C` when copying from a floating terminal selection. Terminal-focused session shortcuts can be remapped under `[terminal.shortcuts]`; set a shortcut to `"none"` to disable it.

> **Tip:** In the file finder or grep, press `Ctrl+t` to toggle a preview panel showing file contents.

### LSP

| Key | Action |
|-----|--------|
| `<leader>ca` | Code actions (`1`-`9` apply that one) |
| `<leader>rn` | Rename symbol |
| `<leader>d` | Search diagnostics |
| `<leader>D` | Show line diagnostic |

### Git

| Key | Action |
|-----|--------|
| `<leader>gg` | Open lazygit |
| `<leader>gc` | Open Git changes picker |

### Harpoon-like Quick Files

| Key | Action |
|-----|--------|
| `<leader>m` | Add current file to harpoon |
| `<leader>h` | Open harpoon menu |
| `<leader>1` | Jump to harpoon slot 1 |
| `<leader>2` | Jump to harpoon slot 2 |
| `<leader>3` | Jump to harpoon slot 3 |
| `<leader>4` | Jump to harpoon slot 4 |

---

## Finder/Picker (Telescope-like)

When a finder popup is open (file finder, grep, buffers, etc.):

### Insert Mode (typing in search)

| Key | Action |
|-----|--------|
| `Ctrl+j` / `Ctrl+n` / `Down` | Move to next result |
| `Ctrl+k` / `Ctrl+p` / `Up` | Move to previous result |
| `Enter` | Open selected file |
| `Esc` | Switch to normal mode |
| `Ctrl+c` | Close finder |
| `Ctrl+t` | Toggle preview panel |
| `Ctrl+d` | Scroll preview down |
| `Ctrl+u` | Scroll preview up |

### Normal Mode (navigating results)

| Key | Action |
|-----|--------|
| `j` / `k` | Move down/up |
| `g` | Go to first result |
| `G` | Go to last result |
| `Enter` | Open selected file |
| `Esc` / `Ctrl+[` / `Ctrl+c` | Close finder |
| `i` | Enter insert mode |
| `p` | Toggle preview |
| `Ctrl+d` | Scroll preview down |
| `Ctrl+u` | Scroll preview up |

### Harpoon/Marks Finder Actions

| Key | Action |
|-----|--------|
| `d` | Delete selected Harpoon item or mark |
| `K` | Move selected Harpoon item up |
| `J` | Move selected Harpoon item down |

---

## File Explorer

When the file explorer sidebar is focused:

| Key | Action |
|-----|--------|
| `Esc` / `Ctrl+[` / `q` | Close explorer |
| `j` / `Down` | Move down |
| `k` / `Up` | Move up |
| `gg` | Move to top |
| `G` | Move to bottom |
| `Ctrl+d` / `Ctrl+u` | Move half page down/up |
| `Ctrl+f` / `Ctrl+b` | Move page down/up |
| `Enter` | Toggle directory or open file |
| `l` / `Right` | Expand directory or open file |
| `h` / `Left` | Collapse directory |
| `Tab` | Toggle expand/collapse |
| `W` | Collapse all directories |
| `R` | Refresh explorer and git status |
| `?` | Show the explorer key card (any key closes it) |
| `-` | Go to parent directory |
| `Ctrl+l` | Focus editor and keep explorer open |
| `>` | Widen explorer sidebar |
| `<` | Narrow explorer sidebar |
| `=` | Reset explorer sidebar width |
| `a` | Create file or directory |
| `r` | Rename selected item |
| `d` | Delete selected item (then `y` to delete, `n` or `Esc` to keep) |
| `/` | Search explorer |
| `Ctrl+w` / `Ctrl+u` | Delete previous word / delete to start in explorer search |
| `n` / `N` | Next/previous search match |
| `c` | Copy selected item |
| `x` | Cut selected item |
| `p` | Paste copied/cut item |

---

## Harpoon-like Quick Files

Quick file switching for frequently used files (inspired by [harpoon.nvim](https://github.com/ThePrimeagen/harpoon)).

| Key | Action |
|-----|--------|
| `]h` | Go to next harpoon file |
| `[h` | Go to previous harpoon file |

See [Leader Key Mappings](#leader-key-mappings) for adding files and jumping to slots.

---

## Start Screen

Launching `nevi` with nothing to edit shows the start screen: recent files
with their projects, harpoon pins, and key hints.

| Key | Action |
|-----|--------|
| `1` - `9` | Open the numbered recent file |
| `h` then `1` - `9` | Jump to that harpoon slot (same slots as `<leader>1`-`<leader>4`) |

Every other key behaves as normal — start typing, open the finder, or open a
file and the screen goes away on its own.

## Commands

Type `:` to enter command mode. Implemented commands include:

### Command-Line Editing

While typing an Ex command after `:`.

| Key | Action |
|-----|--------|
| `Ctrl+b` | Move to beginning of command line |
| `Ctrl+e` | Move to end of command line |
| `Ctrl+w` | Delete word before cursor |
| `Ctrl+u` | Delete from cursor to beginning of command line |
| `Ctrl+r {reg}` | Insert register contents |
| `Ctrl+v` / `Ctrl+q` | Insert the next key literally |
| `Ctrl+k {char1}{char2}` | Insert a Vim-compatible digraph, for example `a:` -> `ä` |
| `Ctrl+d` | List command-line completions |
| `Ctrl+l` | Complete longest common command prefix |
| `Ctrl+a` | Insert all matching command completions |
| `Ctrl+f` | Open command-line window |
| `Alt+r` | Toggle command history window |
| `Tab` | Accept the selected completion: a command name, or an option name after `:set` |
| `Shift+Tab` | Accept previous completion |
| `Ctrl+n` / `Ctrl+p` | Select next / previous popup item |

### File Operations

`Ctrl-S` uses the same format/save policy as `:w`. Explicit-path writes (`:w path` / `:w! path`) and autosave skip formatting. Formatting requires `format_on_save = true`; formatter failure still saves. Write-and-quit commands never request or wait for LSP formatting.

| Command | Action |
|---------|--------|
| `:w` / `:write` | Format if enabled, then save; refuse external disk changes |
| `:w!` / `:write!` | Format if enabled, then overwrite external disk changes |
| `:wa` / `:wall` | Format if enabled and save each modified named buffer |
| `:up` / `:update` | Like `:w`, but only if the buffer is modified |
| `:q` / `:quit` | Quit |
| `:q!` / `:quit!` / `ZQ` | Force quit (discard changes) |
| `:qa` / `:qall` | Quit all |
| `:qa!` / `:qall!` | Force quit all |
| `:wq` | Format with an external formatter if enabled, then save and quit; never wait for LSP |
| `:wqa` / `:wqall` / `:xall` | Format externally if enabled, save all modified named buffers, and quit |
| `:x` / `:exit` / `ZZ` | If modified, format externally if enabled and save; then quit |
| `:xa` | Format externally if enabled, save all modified named buffers, and quit all |
| `:sus` / `:suspend` / `:st` / `:stop` / `Ctrl+z` | Suspend to the shell; `fg` resumes |
| `:e {file}` / `:edit {file}` | Edit/open a file |
| `:pw` / `:pwd` | Show the current working directory |
| `:e!` / `:edit!` | Reload current file and discard changes |
| `:new {path}` / `:touch {path}` | Create a file, or open it if it already exists |
| `:delete` / `:rm` | Delete current file with confirmation |
| `:delete!` / `:rm!` | Force delete current file |
| `:rename {path}` / `:mv {path}` | Rename current file |
| `:mkdir {path}` | Create directory |

### Navigation

| Command | Action |
|---------|--------|
| `:{n}` | Go to line n |
| `:FindFiles` / `:ff` / `:files` | Open file finder |
| `:LiveGrep` / `:grep` / `:rg` | Search in files |
| `:BufferSearch` / `:FindLines` / `:Lines` / `:bl` | Find lines in current buffer |
| `:SearchWord` / `:sw` | Search word under cursor |
| `:Jump` / `:jump` | Start labeled jump mode: type 2 chars, then press a visible label |
| `:FindBuffers` / `:fb` / `:buffers` | Open buffer finder |
| `:FindDiagnostics` / `:diag` / `:fd` | Open diagnostics finder |
| `:DiagnosticFloat` / `:df` / `:linediag` | Show diagnostics for cursor line |
| `:GitChanges` / `:gitchanges` / `:changes` / `:gc` | Open changed Git files picker with diff preview; `Enter` opens the selected file |
| `:Explorer` / `:ex` | Toggle file explorer |
| `:Explore` / `:Ex` | Open file explorer |

### Buffers

| Command | Action |
|---------|--------|
| `:bn` / `:bnext` / `:n` / `:next` | Next buffer |
| `:bp` / `:bprev` / `:N` / `:prev` | Previous buffer |
| `:bfirst` / `:bf` / `:brewind` / `:br` | First buffer |
| `:blast` | Last buffer |
| `Ctrl+^` | Switch to the alternate buffer, the one this window showed last (reopens it if closed) |
| `[b` / `]b` | Previous / next buffer, a count moves several |
| `[B` / `]B` | First / last buffer. With a count, go to that 1-based position in the buffer list. An out-of-range count reports `E86: Buffer {count} does not exist` and stays put. |
| `:bd` / `:bdelete` | Close current buffer (fails if unsaved) |
| `:bd!` / `:bdelete!` | Force close current buffer |

> **Note:** The alternate file is tracked once for the whole editor, not per window like Vim, so switching buffers in one split also changes what `Ctrl+^` and the `"#` register point at in the other.

### Splits

| Command | Action |
|---------|--------|
| `:vs` / `:vsplit` | Vertical split |
| `:sp` / `:split` | Horizontal split |
| `:only` / `:on` | Close all other panes |

### Search

| Command | Action |
|---------|--------|
| `:noh` / `:nohlsearch` | Clear search highlights |
| `:s/{pattern}/{replacement}/` | Substitute on current line |
| `:%s/{pattern}/{replacement}/` | Substitute in entire file |
| `:ProjectReplace/{pattern}/{replacement}/[g]` / `:PReplace/{pattern}/{replacement}/[g]` | Preview project-wide literal replace in a read-only `[project-replace]` buffer |
| `:ProjectReplaceApply` / `:PReplaceApply` | Apply the last project replace preview |

`ProjectReplace` is preview-first. It does not change files until
`:ProjectReplaceApply` is run. A file that is open in a buffer is changed in
that buffer as one undo step and left unsaved (use `:wa`); other files are
written to disk. V1 uses literal matching, respects the file finder ignore
settings, skips non-UTF-8 files, and blocks apply if a matched file has unsaved
changes, is open read-only, or changed after the preview was created. Use
an alternate delimiter such as `#` when the pattern or replacement contains `/`,
for example `:ProjectReplace#/api/v1#/api/v2#g`.

### LSP

| Command | Action |
|---------|--------|
| `:Format` / `:format` | Format current document |
| `:rn [name]` / `:lsprename [name]` | Rename symbol |
| `:codeaction` / `:ca` | Show code actions |
| `:ToolInstall` / `:LspInstall` | Open read-only `[tool-installer]` report with missing LSP/tool install commands |
| `:LspRestart` / `:lsprestart` | Restart the current file's language server |

### Other

| Command | Action |
|---------|--------|
| `:Themes` | Open theme picker |
| `:Keymaps` / `:keys` | Open the searchable keybinding cheatsheet |
| `:MarkdownPreview` / `:mdp` | Open a rendered Markdown reader for the current `.md` file (`j`/`k`, `Ctrl+d`/`Ctrl+u`, `g`/`G`, `q`) |
| `:set mouse` / `:set nomouse` / `:set mouse=` | Turn mouse capture on or off for the session |
| `:set signcolumn={auto,yes,no}` / `:set scl=...` | Show the git/diagnostic gutter always, only while a sign exists, or never |
| `:set number` / `:set nu` | Show line numbers. `:set nonumber` hides them, `:set number!` or `:set invnumber` flips the setting |
| `:set relativenumber` / `:set rnu` | Relative line numbers, with the same `no`, `!`, and `inv` forms |
| `:set wrap` | Soft wrap, with the same `no`, `!`, and `inv` forms |
| `:set cursorline` / `:set cul` | Highlight the cursor row, with the same `no`, `!`, and `inv` forms |
| `:set bufferline` / `:set nobufferline` | Show or hide the bufferline for the session, with the same `!` and `inv` forms |
| `:set ignorecase` / `:set ic` | Ignore case in `/`, `?`, `n`, `N`, `*`, `#` and `:s` patterns, with the same `no`, `!`, and `inv` forms |
| `:set smartcase` / `:set scs` | With `ignorecase` on, a typed pattern that has an uppercase letter matches case. `*` and `#` are not affected. Same `no`, `!`, and `inv` forms |
| `:set tabstop={n}` / `:set ts={n}` | Tab width |
| `:set scrolloff={n}` / `:set so={n}` | Lines kept visible above and below the cursor |
| `:set fillchars=eob:{c}` / `:set fcs=...` | Character drawn on rows past the end of the file, like `eob:~`. `eob:\ ` is a blank, and `:set fcs=` goes back to the UI style's default |
| `:set {option}?` | Show an option's current value. Several options can follow one `:set`, like `:set nu rnu so=3` |
| `:Theme {name}` / `:theme {name}` / `:colorscheme {name}` | Set theme |
| `:LazyGit` / `:lg` | Open lazygit |
| `:checkhealth` / `:CheckHealth` / `:Health` | Open read-only `[health]` report with config, keymap, profiling, LSP, and external tools |
| `:FlightRecorder` / `:WhySlow` / `:flight` | Open read-only `[flight-recorder]` report with recent in-memory timing events |
| `:ConfigOpen` / `:ConfigEdit` / `:config` | Open the user config file, creating it first if needed |
| `:ConfigDefaults` / `:defaults` | Open read-only `[config-defaults]` buffer with latest built-in default config |
| `:!{command}` | Run external shell command |
| `:Terminal` / `:term` | Toggle floating terminal |
| `:TerminalNew [name]` / `:termnew [name]` | Create floating terminal session |
| `:TerminalNext` / `:termnext` | Switch to next floating terminal session |
| `:TerminalPrev` / `:termprev` | Switch to previous floating terminal session |
| `:TerminalList` / `:termls` | List floating terminal sessions |
| `:Terminals` / `:termmenu` | Open floating terminal session picker (`Enter` selects, `d` kills, `n` creates, `r` renames) |
| `:TerminalSelect {n}` / `:termsel {n}` | Select floating terminal session |
| `:TerminalRename` / `:termrename` | Prefill a rename command for the active terminal session |
| `:TerminalRename [n] {name}` / `:termrename [n] {name}` | Rename active terminal or terminal session `n` |
| `:TerminalKill` / `:termkill` | Kill floating terminal |
| `:CopilotAuth` / `:Copilot` | Sign in to Copilot |
| `:CopilotSignOut` | Sign out of Copilot |
| `:CopilotStatus` | Show Copilot status |
| `:CopilotToggle` | Toggle Copilot |
| `:marks` | Show marks picker |
| `:delmarks {m}` / `:delm {m}` | Delete marks |
| `:delmarks!` / `:delm!` | Delete all local lowercase marks |
| `:HarpoonAdd` | Add to harpoon |
| `:HarpoonMenu` | Open harpoon menu |
| `:Harpoon1` - `:Harpoon4` | Jump to harpoon slot |

---

## Missing a keybind?

If there's a vim keybind you use that's not implemented, please [open an issue](https://github.com/anthonyamaro15/nevi/issues) and we'll prioritize adding it!
