# Midterm manual

See the [project page](../README.md) to get started. The key combinations below use macOS notation. See [Linux](#linux) for the corresponding Linux and WSL shortcuts.

## Features

### Commands and the prompt

In **zsh**, each command and its output form a block. A fine line separates blocks. Failed commands have a red bar and background. Hover over a block to see its duration and exit code. Click the left margin to select it or use `⌘↑` and `⌘↓` to move between blocks. Press `⌘C` to copy the selected output or `⌘⇧C` to copy the command.

#### Customize the prompt

The built-in prompt shows your directory above the cursor. Git runs in the background, so you can type immediately. Until Git responds, Midterm displays the last known state for the directory. In a repository, you’ll see the branch or detached commit, followed by `± 0` for a clean tree or a summary such as `± 3 +12 -4` for three changed files, twelve additions and four deletions. The labels wrap as units and wait for the next prompt if adding a row would move your text. Midterm draws them without a Nerd Font. To use Starship, Powerlevel10k or your own prompt, set `prompt = "shell"`.

#### Edit a command

Click anywhere in the command to move the cursor. Use `⌥←` and `⌥→` to move by word and `⌥⌫` to delete one, including in full-screen agents. Use `⌘←` and `⌘→` to jump to either end, `⌘⌫` to clear the line and `⇧↩` to insert a newline, including in Claude Code. Recognized commands, aliases, functions and built-ins turn green. If you use zsh-syntax-highlighting, its colors take precedence.

#### Search your history

- **History**. Press `↑` at the prompt to see commands and when they ran. Type to filter, move with `↑↓`, press `↩` to run, `⇥` or click to edit, or `Esc` to dismiss. In a multiline command, `↑` moves up one line. The menu combines your shell’s history (zsh, bash or fish) with the current session, excluding commands that start with a space. To disable it, set `history_menu = false`.

#### Complete commands and paths

- **Suggestions**. Midterm shows the latest matching command after the cursor. Accept it with `⇥`, `→` or `⌘→`, or accept one word with `⌥→`. It can also complete unique paths and find existing directories for `cd` and `pushd`, including matches in `$cdpath`. A second Tab opens the completion menu. If installed, zsh-autosuggestions supplies suggestions. To turn them off, set `autosuggest = false`.

#### Open the command palette

- **Command palette**. Press `⌘P` to search actions or your zsh or bash history. On Windows, `Ctrl+Shift+P` searches the history of the active PowerShell or Git Bash profile. Selecting a past command puts it at the prompt for you to review before running it.

### Spaces and panes

To **reorder spaces**, drag a tab left or right along the top bar. The other tabs move aside to show where it will land. Release to place it or press `Esc` to cancel.

The start screen fills the window until you open a terminal or agent. Each pane has a header. Drag it, or hold `⌘` and drag anywhere in the pane. Drop near a side to split, in the center to swap or at the outside edge to take a whole row or column. The highlighted area previews the drop. Close the last pane with `⌘W` or its close button to return to the start screen.

#### Resize or maximize a pane

- **Resize** by dragging a divider or pressing `⌃⌘` with an arrow key. Double-click a divider to give both sides equal space. Press `⌃⌘0` to equalize all panes. Below 12 columns by 3 rows, a pane collapses into a strip without reflowing its output. Click the strip, drag its edge or use `⌘⌥` with an arrow to reopen it.
- **Maximize** with `⇧⌘↩`, the header button or a double-click on the header. The other panes remain visible as strips with their names, agent icons and activity. Click a strip to switch. Restore the previous sizes with `⇧⌘↩`, or split or equalize the panes.

#### Float a pane

- **Float** a pane over the others with `⌥⌘F` when there are at least two panes. Drag its header to move it and its edges or corners to resize. It snaps to the nearest corner when the window changes size. The header buttons collapse it to a status indicator, dock it or close it. Drag it to an edge to dock there.

#### Names, layouts and typing in several terminals

- **Right-click menu**. In a terminal, copy, paste, split, clear or **export its output** to a file. On a tab, **rename** it, duplicate it, close the others or save it as a layout.
- **Layouts**. “Save current space as layout” remembers each terminal’s directory and how the space is split. Open layouts from the palette. They are stored in `layouts.toml`, next to `config.toml`.
- **Broadcast input** (`⌥⇧⌘B`) sends what you type or paste to every terminal in the space. Press it again to stop.
- **Git worktrees**. “New git worktree” in the palette asks for a branch name, creates the branch if needed and opens it in a new space. Existing worktrees are listed there too.
- **SSH**. The palette offers the servers in `~/.ssh/config`.

#### Confirm before closing

Set `confirm_close = "running"` to be asked before closing a pane, a tab or the app while something is running, or `"always"` to be asked every time. By default Midterm doesn’t ask (`"never"`), because `⌘Z` brings back what you closed.

#### Drop Midterm down with a shortcut (macOS)

With `quake_mode = true`, `⌃\`` shows or hides Midterm from any app, attached to the top of the screen. Change the shortcut with `quake_hotkey` and the height with `quake_height`.

#### Turn off animations

- **Motion**. Pane movements take about 200 ms. Midterm respects Reduce Motion. Set `animations = false` to disable transitions, fades, hover effects, scrolling titles and window zoom. The cursor blinks without fading and activity indicators still spin.

#### Restore your session

**Session restore** saves window positions and sizes, tabs, splits, tool panes, terminal output, colors and command blocks on quit, shutdown or logout. Each terminal reopens in its directory with a dated divider above the new prompt. Commands stop on quit. Claude Code, Codex and Antigravity conversations resume with `claude --resume`, `codex resume` and `agy --resume` using their session IDs. Codex conversations resume only when there is no doubt which one it is: Codex reports it (`OSC 7577`) or, when it doesn’t (with full disk access, for example), it is the only one in that folder with the name shown in the title. Unnamed conversations, or a customized Codex title, may not resume. Gemini CLI, opencode, Copilot, Qwen Code, Goose and Kimi don’t give their session ID, so the agent’s latest conversation reopens, and only if that agent isn’t in another pane, to avoid opening the same one twice. Closing the last window discards the session but remembers its position. The first running instance saves and restores your session in the `session/` folder inside your system’s data directory (see Configuration). Set `restore_session = false` to turn restoration off.

**Quitting on macOS closes everything** (closing the last window quits too), including processes you detached from the terminal: `tmux` and `screen` servers, anything started with `nohup` or `setsid`, and agent daemons. They receive SIGTERM, and whatever is still running after 3 seconds receives SIGKILL. This is deliberate: while one of them is alive, the Dock shows the app as running in the background. To keep something running after you quit, start it outside Midterm (with `launchd`, for example) or on another machine. Closing a tab, a pane or any window but the last leaves detached processes alone. On Linux, detached processes keep running after you quit.

If Midterm cannot read your session or detects an incompatible version, it warns you and leaves the saved folder intact. To start fresh, quit Midterm and move `session/` to a private location. The backup may contain sensitive terminal output. If two starts in a row crash right after restoring your session, the next one sets it aside as `session.failed-<date>` in the same directory, tells you and starts clean.

### Git changes and project files

Press `⌘E` or click the branch or changes label to see the active repository’s uncommitted changes, including untracked files. Each file shows additions and deletions, syntax highlighting and word-level changes. Click a gap to reveal context. Lockfiles and very large diffs start collapsed. The view follows the active terminal and refreshes after commands and when you return to the window. Drag the right edge to collapse the panel to a summary. Run `midterm --diff` to open it at startup.

#### Navigate a diff with the keyboard

- Scroll with `↑↓` or `j k`. Move between changes with `n` and `p` or between files with `]`, `[` and `⇥`.
- Press `↩` to toggle a file, `a` to toggle all files and `e` to expand context.
- Press `s` to stage the hunk marked in the margin: the one under the pointer or, when you move with the keyboard, the first one in view. Press `X` to discard it. The first press marks it in red and the second confirms, because it can’t be undone. An untracked file goes to the Trash.
- Press `f` to switch between docked and full-window views. In the latter, you also get a file list.
- Copy a path with `y`, reload with `r` and close with `Esc`. Move focus with `⌘⌥←` and `⌘⌥→`.

Midterm runs Git on a background thread and renders only visible lines.

#### Commit, push and stash

- Press `C` or **Commit** to write a message and commit what is staged, or all changes if nothing is. If the commit fails (because of a hook, for example), the dialog comes back with your message.
- Press `S` to stage everything, `U` to unstage the file, `P` or **Push** to push the branch and `Z` to stash your changes. Push and stash ask first.
- Press `v` to switch between the unified and side-by-side views.

These work as if you typed them in the terminal, with your hooks, signing and credentials. They run in the background, one at a time.

When it inspects a repository, Midterm does not run hooks, filters or programs defined by that repository's configuration. Uncommitted changes inside submodules are therefore not counted, and files that go through a repository-defined filter must be staged or discarded from the terminal. Git LFS installed for your user works as usual.

#### Explore project files

**Files** opens with `⇧⌘E` or the Files button at the bottom of the sidebar. The tree starts at the repository root, the current terminal directory outside a repository, or your selected folder on the start screen. It remembers expanded folders per project. File icons identify technologies. Git status letters and colors indicate changes, dots mark affected directories, and ignored paths and `.git` appear dimmed. While visible, the tree refreshes every three seconds, or every twelve seconds in the background. It also refreshes after commands and agent turns and on returning to the window.

- Click a folder to toggle it or a file to open it. Code and text open inside Midterm. Other files use their default apps. Use `⌘`-click to reveal an item in Finder.
- Drag items into a terminal to insert paths or onto the start screen to attach them.
- Use `↑↓` or `j k` to select, `→` or `l` to expand or enter, `←` or `h` to collapse or move up, `↩` to open and `Esc` to return to agents. The header button collapses all folders.
- Right-click a file or folder to open it, reveal it in Finder, copy its path, create a file or folder, rename it or move it to the Trash.
- Search by name with `/` or `⇧⌘F`. Press `↩` to open the first result. Search includes tracked and non-ignored files, skipping hidden and dependency folders outside Git.

#### Search text in the project

Press `⇧⌘G` to search the project’s files as you type, in the background. Select with `↑↓` and press `↩` to open the file at that line. Files ignored by Git, binaries and very large files are skipped.

Here and in `⌘F`, three buttons match case, match whole words or use regular expressions. With the first one off, case only matters if you type a capital letter.

### Agents and activity

Press `⌘J` to jump to the agent waiting for you. Use `⇧⌘A` to see all sessions or `⇧⌘U` to check usage.

#### Read tab activity

A spinning tab icon indicates a running command in at least one pane. Full-screen apps such as Vim, htop and less are excluded. Claude Code and Codex report their status over OSC 7501. A yellow dot means the agent needs permission or an answer. On macOS, the Dock badge counts panes waiting for you. A green or red dot shows how a turn ended in another tab. Midterm also understands OSC 9;4 progress indicators.

When Codex opens a form or its last visible reply ends in a question, the sidebar shows **Waiting for your answer** alongside the question. The queue pauses so you can reply. Press `⌘J` to jump to the pane.

Tab titles combine the directory, command and program title, dropping repeated text. Hover over a truncated title to read it in full. Midterm detects agents by their process, including aliases, scripts and `npx` invocations, even without shell integration.

#### Identify supported agents

<!-- agents --> Claude Code, Codex, Gemini CLI, Antigravity, GitHub Copilot CLI, opencode, Grok Build, Pi, Amp, Cline, Goose, Hermes Agent, Junie, Kilo Code, Kimi, Kiro, MiniMax CLI, Mistral Vibe, OpenClaw and Qwen Code.

The tab shows the agent logo next to the close button. Midterm recognizes Antigravity as `agy`, MiniMax CLI as `mmx` and Grok Build as `grok`, `agent` or `cursor-agent`.

#### Open activity panes

Use the toolbar to open Agents, Ports and Processes. Resize these panes, move between them with `⌘⌥` and the arrow keys, collapse them or close them with `⌘W`. Start with all three open using `midterm --agents --ports --procs`.

#### View sessions and accounts

- **Agents** (`⇧⌘A`) lists agents across all tabs and windows, prioritizing those waiting for you. Claude Code reports its current task, elapsed time, subagents, permission requests and result. Codex also shows whether it is working, waiting or finished. Other agents show activity based on their processes. Click or press `↩` to jump to an agent. Press `s` to send Escape. In the sidebar, middle-click or press `e` to archive a session.
- **Accounts** appear above Archived for agents you’ve signed in to. The ring indicates the percentage of your weekly or monthly allowance remaining. A dash indicates missing data. Select an account for usage details and the next reset in local time. In the sidebar, `Tab` cycles through accounts and `Esc` closes the details.
- The **Agent quotas** setting is on by default. While the sidebar is visible, Midterm periodically checks configured accounts. It may run agent commands and contact providers using your existing sessions. Turn this off in Preferences or set `agent_quotas = false` to hide accounts and stop new checks. Local statistics, MCP access and agent updates work independently.

#### Set up notifications

- **Notifications** appear when an agent outside your view finishes or needs you. Click the notification or press `⌘J` to jump to the highest-priority request. With Midterm in the background, macOS shows a notification and the Dock icon bounces for pending requests. Set `agent_notifications = false` to disable system notifications.

#### Update agents

- **Keep agents updated** is on by default. Midterm runs each installed agent’s update command every six hours. Turn it off in Preferences or set `update_agents = false`. Midterm records version changes in `agent-updates.log` and `agent-versions.json` in the data directory. When release notes are available, it fetches them from GitHub.

#### Find open ports

- **Ports** (`⇧⌘L`) lists web servers with their page title, framework, command, folder and originating tab. It flags listeners visible on the network. Press `↩` to open a server, `c` to copy the URL or `x` to stop it without confirmation. Midterm forces termination after two seconds, or immediately on a second `x`. Press `a` to show other ports. The pane checks ports every three seconds while visible.

#### Find and stop a process

- **Processes** (`⇧⌘M`) shows CPU as a percentage of one core, physical memory, elapsed time, owner, directory, ports, PID and originating tab. The header shows total CPU and memory pressure. Type to filter, press `↩` to go to a tab and `Esc` to clear. Sort with `⇥` or a column heading. Press `⌘⌫` to stop a process and repeat to force termination, or use `⇧⌘⌫` to force it immediately. Midterm protects itself and `loginwindow`. The list refreshes every two seconds while visible.

#### Check agent usage

- **Agent usage** (`⇧⌘U`) covers the last 7, 30 or 90 days or all time. Switch ranges with `←→` or `1` through `4`. Explore input, cached and output tokens, tasks, time, activity by hour, models, projects, tools, compactions, subagents, changed lines and estimated API costs. Input and output charts use different scales. Hover for details, click an agent to filter and press `Esc` to clear or close. Midterm reads local logs from Claude Code, Codex, Grok Build, Copilot, Antigravity, Junie and OpenCode and caches results in `stats.json`. Press `r` to reload. Usage data stays on your computer.

### Browser and agent tools

On macOS, hover over a web address in terminal output to see its controls. Click the link or the arrow to open your default browser. The globe opens a WebKit pane on the right, reusing it if one already exists in the tab. Midterm maps `0.0.0.0` and `[::]` to `localhost`.

#### Navigate in the built-in browser

Press `⌘L` to enter an address. Enter `3000` or `:3000` for `localhost:3000`, or a path such as `/settings` to stay on the same server. Use `⌘R` to reload, `⌘.` to stop, `⌘+`, `⌘-` and `⌘0` for zoom, and `⌥⌘I` for the inspector. Standard editing shortcuts go to the page. Local links targeting a new window open in the pane. External ones open in your default browser, and pages can only open them after a click.

#### Connect an agent with MCP

**Agent tools (MCP)** is on by default. It lets agents running inside Midterm read the output of other panes, including sensitive text. On macOS, agents can also control the built-in browser. Before starting an untrusted agent or project, turn this setting off in Preferences or set `agent_tools = false`.

The built-in browser keeps you signed in between sessions, so an agent can act on those sites as you. Text on a page or in another pane can also try to give the agent instructions, so review what it does where your accounts matter. The browser bar shows **Agent active** while one is using the page.

To keep those logins away from agents, turn on **Isolated browser** in Preferences or set `isolated_browser = true`. The browser then starts without saved cookies or logins, like a private window, and forgets new ones when its last pane closes. Changing the setting reloads open pages. Your saved logins are still there if you turn it off.

Midterm registers its MCP server once per user with installed versions of Claude Code, Codex, Grok Build, Antigravity, Copilot CLI, opencode and Pi. Restart existing agent sessions after registration. Removing a registration keeps it removed unless you move the app. Registration logs are in `mcp-agents.json` and `mcp-agents.log` in the data directory.

For another agent, use the installed Midterm executable with the `mcp` argument as a stdio server. Disabling the setting blocks new tool calls immediately, including on open connections. It leaves existing agent configuration entries in place. With the option off at startup, Midterm skips registration and does not start the MCP listener.

#### Explore MCP tools

- `list_panes` lists panes across windows, their folders, running commands and browser URLs.
- `read_pane` returns recent command blocks, including exit codes, durations and output, or the last lines of a terminal.
- `browser_navigate` opens or reloads a page and waits for it. It can open a browser next to the agent without taking focus.
- `browser_snapshot` returns a text outline of the page or HTML for a selector.
- `browser_click` clicks an element by ref, visible text or CSS selector. It waits for the element to be ready and reports what changed.
- `browser_fill` fills in a field and can submit the form. It also handles selects, checkboxes and React, Vue, Svelte or Angular inputs.
- `browser_press` presses a key or shortcut.
- `browser_scroll` scrolls the page or brings an element into view.
- `browser_wait` waits for an element, text, a URL or an idle network.
- `browser_batch` chains up to 20 of these steps in one call and stops at the first failure.
- `browser_screenshot` captures the viewport at 75% or a single element at full size. Use `scale: 1` for a full-size viewport.
- `browser_console` reports console messages, uncaught errors, rejected promises and failed resources.
- `browser_network` lists `fetch` and `XMLHttpRequest` requests with their status and duration.
- `browser_eval` runs JavaScript with support for `await` and returns JSON, for anything the other tools don’t cover.

#### Use fewer tokens when checking a page

`browser_navigate` lists controls with refs such as `@e3`. Subsequent actions report what changed. When you know the steps, group them with `browser_batch`. A batch confirms completed steps together and keeps individual warnings. End with `snapshot` to choose what to read. This example submits a search, waits for results and returns just the list.

```json
{"steps":[{"tool":"fill","text":"Search","value":"midterm","submit":true},{"tool":"wait","selector":"#results"},{"tool":"snapshot","selector":"#results","max_chars":800}]}
```

- Use `snapshot: false` to skip automatic summaries. Errors and explicit reads still appear. Cancelling a wait or batch stops the remaining steps.
- In `browser_snapshot`, use `interactive: true` for controls and status messages or `filter: "Invoice 23"` to find a table row with its buttons. The full outline includes link URLs, options and field values, except passwords.
- Set `changes: true` on `browser_snapshot`, `browser_console`, `browser_network` or `read_pane` for updates since the same agent’s last read in that pane with matching filters. The first read sets the baseline. With shell integration, terminal updates include appended output and command status changes. If a command rewrites its output, you get the current block again.
- Pane output, outlines, HTML and JavaScript results default to 6,000 characters. Console and network logs default to the last 3,000. Set `max_chars` up to 60,000. To continue an outline or HTML result, repeat the query with the returned `offset`.
- Use `errors_only: true` in the console or `failed_only: true` in the network log to focus on failures. Logs group consecutive repeats. Repeated requests with the same outcome show a count and a latency range.

#### How the connection works

While an agent uses the browser and for two minutes afterwards, the page keeps rendering and playing media in the background. Screenshots are unavailable while the window is minimized or Midterm is hidden with `⌘H`.

Midterm exposes a user-only Unix socket in your temporary directory. Each pane receives its location in `MIDTERM_SOCKET`. Only processes descended from a pane’s shell can use it. Outside Midterm, `midterm mcp` offers no tools.

### File previews and editing

Hover over an existing path in terminal output to preview it without moving focus.

- **Code and text** show up to 20 numbered, highlighted lines, the language, line count and size. Paths like `src/app.rs:42:7` center the preview on line 42.
- **Images, videos, PDFs and fonts** use Quick Look thumbnails where available and Finder icons otherwise.
- **Directories** show the first entries and an item count.

#### Resolve file paths

Relative paths resolve against the shell directory and directories passed to the command. Midterm recognizes home paths, quotes, surrounding punctuation, Git diff prefixes, `file://` URLs with a line (`#L42` or `:42`), wrapped paths and names with spaces in `ls` output.

#### Open, edit and save a file

Click a folder to change directory or, while a command runs, open it in Finder. Click a text file to edit it in Midterm. Files over 4 MB open read-only. Select with the mouse or Shift and undo with `⌘Z`.

- Press `⌘F` to search. Navigate matches with `↩` and `⇧↩` or `⌘G` and `⌘⇧G`. Click the text to resume editing.
- Press `⌘E` to expand or dock the viewer, `⌘R` to reload while preserving unsaved changes, `⌘S` to save or `Esc` to save and close.
- Switching files, clicking the terminal or quitting also saves. If another program changed or deleted the file, Midterm keeps the editor open and warns you. Choose Save (`⌘S` on macOS, `Ctrl+S` on Linux and Windows) to overwrite that version or recreate the file. A further change triggers a new warning.
- If something can’t be saved when you quit, Midterm stays open and says why. Quit again to leave anyway. Your edits are kept as a copy in the `recovered/` folder inside the data directory, and Midterm tells you the next time it opens. The same happens if the computer shuts down.
- A symbolic link is edited at its target when that is in the same repository (or, outside one, in the same folder). Otherwise it opens read-only.
- Use `⌘`-click to reveal a path in Finder or `⌘⌥`-click to open it with the default app. Clicks within your current command still move the cursor.
- Programs that use the mouse, such as many agents and editors, receive plain clicks. Hold `⌘` there to preview a path, and `⌘`-click a path or file link to open it inside Midterm at its line. Use `⌘⌥`-click to open it with the default app.

#### Disable previews

Move away, type or scroll to dismiss a preview. Programs that capture the mouse skip previews. Set `file_preview = false` to disable them.

### Code editor

Open a file from the tree to start typing. You can also click the shortcuts in the bottom bar.

| Shortcut | Action |
| --- | --- |
| `⌘Z` / `⇧⌘Z` or `⌘Y` | Undo / redo. On Windows and Linux you can also use `Ctrl+Z` / `Ctrl+Shift+Z` or `Ctrl+Y`. |
| `Ctrl+Space` or `⌥Esc` | Request suggestions. They also appear as you type. Navigate with `↑↓`, accept with `Tab`, `↩` or a click, and dismiss with `Esc`. |
| `F8` / `⇧F8` | Jump to the next / previous error. Click the error count or hover over a line to read a longer message. |
| `⌘/` | Toggle line comments in languages that support them. |
| `⌥↑↓` / `⇧⌥↑↓` | Move / duplicate a line or selected block. |
| `⌘↩` / `⇧⌘↩` | Insert a line below / above. |
| `Tab` / `⇧Tab` | Indent / outdent a block. |

#### Suggestions and diagnostics

The editor suggests language keywords and names from the file. For editable files up to 512 KiB it analyzes unsaved text in the background and marks syntax errors in JS, JSX, TS, TSX, Rust, Python, Go, HTML, CSS, JSON and TOML. With Node and a global installation of TypeScript or the one bundled with VS Code, it also checks types and suggests members in JS and TS. Set `MIDTERM_NO_TYPESCRIPT=1` to disable that local service. Stream mode hides suggestions and error messages.

### Remote control

Use the phone button, the Midterm menu or the palette to display a QR code. If remote control is already on, click **Show QR**. Scan it with your phone to open the web app. Keep your computer running. You can connect over cellular data or another network.

On iPhone, notifications only work with the web app on the Home Screen. Tap **Prepare** in the Notifications card, then **Share › Add to Home Screen**. The icon keeps the access to your computer. If it opens unpaired, paste the link from **Copy link**.

Remote control works with one copy of Midterm at a time. A second copy waits and takes over when the first one quits. If another computer uses the same link, the last one to connect gets the phones and the previous one tells you. To take them back, open the phone card.

#### Approve tasks from your phone

Sessions waiting for you appear first. Tap to approve or decline requests, read live output and history, send keys or type directly. Messages sent while an agent is working go into a queue.

Approve and Reject only appear when the card shows the whole command. If it is too long, the agent shortens it or Midterm does not recognize the question, open the session and answer there with the keys. Messages are not sent to an agent waiting for permission, because `⏎` would approve it: the text goes back to the field on your phone.

For agents that do not report their status (opencode, Kimi, Gemini CLI…), Midterm checks whether the screen seems to show a question. If so, it holds the message back and tells you. That check can be wrong, so sending again within a minute goes through. These agents do not use the queue: messages are sent even while they are working.

Fit to phone temporarily resizes the pane to your screen and restores it when you leave. After 45 seconds of desktop inactivity, the phone can notify you of completed turns or requests while the web app is in the background.

#### Revoke access from your computer

When a phone connects, Midterm hides the QR code and updates the count next to the phone icon. If you see an unfamiliar connection or have shared the link, click **Revoke access** at the top right (**Revoke** in narrow windows). You can also press `⌘P` and search for **Revoke mobile access**.

One click disconnects **all phones**, invalidates the QR code and link, and turns off remote control. You can revoke access even when nobody is connected. To reconnect, click the phone icon and scan the new QR code.

**New code** replaces the QR code while keeping remote control on. Both actions cancel pending messages from phones in the agent queue. **Unlink this phone** only clears the pairing for the current browser.

#### Encryption and unpairing

**The QR code and link give full control of your terminals.** Keep them private. Stream mode hides the QR code and blocks copying the link. The web app removes the key from the address bar on startup. Messages use AES-256-GCM end-to-end encryption. The relay never receives the key, but it serves the web app that uses it: choose one you trust. If the clock on your phone is wrong, the web app uses the time of your computer. If a message goes missing on the way, the connection starts again. While remote control is active, `caffeinate -i` prevents idle sleep on your Mac.

The browser stores a non-exportable key in IndexedDB when available. If storage is blocked, the pairing lasts for the current tab and push alerts are unavailable. The desktop stores the pairing in `remote.json` in its data directory on macOS and Linux, or in `remote.dat` protected by DPAPI on Windows. Set `MIDTERM_REMOTE_RELAY` to use your own trusted HTTPS relay.

### Stream mode

Turn on Stream mode in Preferences, from the command palette or with `stream_mode = true`.

#### What gets masked

- **Secret masking** covers recognized API keys, JWTs, bearer tokens, URL passwords, secret assignments, environment values and private keys with gray bars. It also applies to previews, diffs, history, the palette, tabs and processes. Detection may hide ordinary code that resembles a secret.

#### Text and keystrokes

- **Larger text** uses `stream_font_size`, which defaults to 18 points.
- **Keystrokes** appear at the bottom of the window. Prompt text disappears after 1.6 seconds. Input inside programs and password prompts stays hidden. To turn off keystroke display independently, use Preferences, the palette or `stream_keys = false`.

### Preferences and terminal support

Open Preferences with `⌘,`. Midterm starts in your system language if it is English or Spanish, and in English otherwise. Choose either one, preview a theme or installed monospace font with `↑↓`, confirm with `↩` or cancel with `Esc`. Changes apply immediately. Midterm edits individual lines in `config.toml` to preserve comments and reloads the file when you return to the window.

#### Terminal support

By default, Midterm asks before a program reads the clipboard via OSC 52. **Approve** shares the contents once with the pane shown in the prompt. Reject or dismiss the prompt to keep the clipboard private.

**Always allow in all panes** saves `clipboard_read = "allow"`. It answers this request and allows programs in any pane to read the clipboard in the future without prompting. Other pending requests are discarded. In **Preferences → Clipboard read (OSC 52)**, choose **Ask** (`"ask"`) to review each read again or **Deny** (`"deny"`) to block all reads.

**Images**. Midterm shows the images that programs send with the Kitty graphics protocol or Sixel (`chafa`, `timg`, `yazi` and others). For your safety it doesn’t open files named by a program: the image has to arrive through the terminal. Images are not saved with the session.

**Kitty keyboard protocol** (CSI u). Programs that request it can tell apart combinations such as `⇧↩` or `⌃I`. The keyboard goes back to normal after each command, even if the program crashed.

**Bell**. Off by default. Set `bell = "visual"` to flash the pane or `"sound"` to play the system sound.

**Pasting several lines** into a program that would run them as they arrive asks for confirmation. Turn it off with `confirm_multiline_paste = false`.

Midterm supports 24-bit color, bold, italics, colored and wavy underlines, CJK, emoji, IME, dead keys, mouse input, bracketed paste, OSC 8 links, OSC 52 clipboard access, synchronized updates, scroll regions, XTVERSION, per-pane focus events, OSC 7501 and OSC 9;4. It draws box and block characters directly to avoid gaps. Drag files into a terminal to insert their paths. Long commands can signal completion in the Dock while the window is in the background.

## Shortcuts

| Shortcut | Action |
|---|---|
| `⌘T` | New space |
| `⌘D` | New terminal pane in the same directory |
| `⌥⌘D` / `⇧⌘D` | Split right / down |
| `⌘W` / `⌘⇧W` | Close pane / tab |
| `⌘Z` | With the pointer over the tab bar, reopen the last closed pane or tab. Within five seconds, its processes are still running. Later, restore output and resume the agent conversation. You can also use the palette. |
| `⌘⌥` + arrows | Move between panes |
| `⌥⇥` / `⌥⇧⇥` | Next / previous pane in the space |
| `⌘]` | Next pane |
| `⌃⌘` + arrows | Resize active pane |
| `⌃⌘0` | Equalize pane sizes |
| `⇧⌘↩` | Maximize pane / restore tab |
| `⌥⌘F` | Float / dock pane |
| `⌘1`…`⌘9`, `⌃⇥`, `⌘⇧←/→` | Switch tabs |
| `⌘P` | Command palette and history |
| `⌘E` | Git changes |
| `⇧⌘E` | Project files in the sidebar |
| `⇧⌘A` / `⇧⌘L` / `⇧⌘M` | Agents / ports / processes |
| `⇧⌘U` | Agent usage |
| `⌘J` | Jump to the agent waiting for you |
| `⌘L` / `⌘R` in the browser | Edit address / reload |
| Click a path | Change directory or open file |
| `⌘`-click a path | Reveal in Finder. Use `⌘⌥`-click to open in the default app. In programs that use the mouse, `⌘`-click opens it inside Midterm. |
| `↑` at the prompt | Open history. Press `↩` to run, `⇥` to edit or `Esc` to close. |
| `⇥` or `→` with a suggestion | Accept it. Use `⌥→` for one word. |
| `⌘F`, `↩` / `⇧↩` | Search pane, previous / next match |
| `⇧⌘F` | Search agents in the sidebar |
| `⇧⌘G` | Search text in the project’s files |
| `⌥⇧⌘B` | Type in every terminal of the space |
| Right-click | Menu for the terminal, tab or file |
| `⌘↑` / `⌘↓` | Previous / next command block |
| `⌘C` | Copy selection or selected block output |
| `⌘⇧O` / `⌘⇧C` | Copy block output / command |
| `⌘V` | Paste |
| `⌘K` | Clear screen and scrollback |
| `⌘A` | Select all |
| `⌘+` / `⌘-` / `⌘0` | Increase / decrease / reset text size |
| `⌘N` | New window |
| `⌃⌘F` or `⌘↩` | Full screen |
| `⌘,` / `⌘⌥,` | Preferences / edit `config.toml` |
| `⌘` + click | Open link |
| Double / triple click | Select word / line |

## Configuration

Press `⌘⌥,` to create the settings file with defaults and open it. Use Preferences (`⌘,`) for common options. On Linux and Windows, use `Ctrl+Alt+,` to open the file and `Ctrl+Shift+,` for Preferences.

| System | Configuration | Data and saved sessions |
| --- | --- | --- |
| macOS | `~/.config/midterm/config.toml` | `~/Library/Application Support/midterm` |
| Linux and WSL2 | `~/.config/midterm/config.toml` | `~/.local/share/midterm` |
| Windows | `%APPDATA%\midterm\config.toml` | `%LOCALAPPDATA%\midterm` |

An absolute `XDG_CONFIG_HOME` overrides the settings directory. On Linux, `XDG_DATA_HOME` overrides the data directory. If the file contains errors, the running app keeps its previous settings. When starting with an unreadable configuration, Midterm skips automatic updates, agent integrations and session restoration, preserving the previous session.

```toml
language = "en"            # "en" or "es"
# font_family = "Hack"         # Bundled on macOS and Linux
font_size = 13.0
line_height = 1.25
padding = 16.0
scrollback = 5000          # Higher values use more memory
theme = "dark"             # "dark" or "light" for Geist
option_as_alt = "none"     # "none", "left", "right" or "both"
shell_integration = true
prompt = "midterm"         # Use "shell" for your own prompt in new panes
dim_inactive_panes = true
copy_on_select = false
history_menu = true        # Up opens history, Ctrl+P stays with zsh
autosuggest = true         # Tab or Right accepts the suggestion
file_preview = true        # Hover to preview a path
cursor_style = "block"     # "block", "beam" or "underline"
cursor_blink = true        # Steady after 30 seconds idle or at the program’s request
animations = true          # Transitions, fades and hover effects
notify_after_secs = 10.0   # Set to inf to disable
agent_notifications = true # System notifications in the background
update_agents = true       # Run each agent’s update command
agent_quotas = true        # Check account quotas for the sidebar
agent_tools = true         # Allow MCP access to other panes
isolated_browser = false   # macOS: built-in browser without saved cookies or logins
check_updates = true       # Check for new Midterm releases
restore_session = true     # Save sessions and terminal output
background_opacity = 1.0   # 0.3–1.0
background_blur = false    # Blur behind translucent windows
stream_mode = false        # Mask secrets, enlarge text and show keystrokes
stream_keys = true         # Show keystrokes in stream mode
stream_font_size = 18.0    # Text size in stream mode
start_screen = true        # Start on the agents screen, or false for a terminal
ligatures = true           # macOS: ligatures (->, =>, !=, ===) if the font has them
bell = "none"              # "none", "visual" or "sound"
notification_sound = true  # Play a sound with system notifications
confirm_close = "never"    # "never", "running" or "always"
confirm_multiline_paste = true # Ask before pasting lines that would run on their own
quake_mode = false         # macOS: show or hide Midterm with quake_hotkey
quake_hotkey = "ctrl+`"    # Works from any app
quake_height = 0.45        # Share of the screen it takes (0.20–0.95)

[keybindings]              # Your shortcuts, or "none" to remove one
# "cmd+shift+h" = "focus_left"

# [[snippets]]             # Commands or prompts listed in the palette
# name = "Git status"
# command = "git status -sb"
# run = true               # Run it when chosen; otherwise it is only typed

[colors]                   # Optional theme overrides
# background = "#000000"
# accent = "#52a9ff"
# palette = ["#2a2a2a", ...16 colors]
```

Choose `system` to follow the system appearance or pick `dark`, `light`, `dracula`, `nord`, `one-dark`, `tokyo-night`, `catppuccin-mocha`, `catppuccin-latte`, `gruvbox-dark`, `gruvbox-light`, `rose-pine`, `rose-pine-dawn`, `kanagawa`, `solarized-dark`, `solarized-light`, `monokai-pro`, `everforest-dark`, `ayu-dark`, `github-dark` or `github-light`.

To use your own theme, save it in the `themes/` folder next to `config.toml` and choose it by its file name. Ghostty themes work, and so do TOML files with `background`, `foreground` and `palette`.

Actions in `[keybindings]` are names such as `split_right`, `close_pane`, `toggle_broadcast`, `focus_left` or `resize_up`.

On a Spanish keyboard, keep `option_as_alt = "none"` to type `@ # | \ [ ] { } ~` with Option. Word navigation and deletion shortcuts still work.

## Shell integration

**zsh** integration runs automatically. A temporary `ZDOTDIR` loads your configuration and installs hooks for OSC 133 prompt, input, command and exit status events. Your shell files stay unchanged. With `prompt = "midterm"`, Midterm replaces `PROMPT` and `RPROMPT` inside the app. Each label uses a private `OSC 7717;chip=<type>` marker. Use `prompt = "shell"` to keep your own prompt.

**fish** integration also runs automatically on macOS and Linux, without changing your `config.fish`. You get command blocks, history and agent resume. If you added the snippet this manual used to suggest, you can remove it. Until then, Midterm replaces it.

Midterm signs each block’s command with the pane’s `MIDTERM_KEY`. Unsigned commands stay out of history and the repeat action so terminal output cannot insert commands there. The command travels encoded (`cmdline_url=`) to keep its line breaks.

On macOS and Linux, **bash 4.4 or later** also marks the start and end of each command. The bash 3.2 bundled with macOS opens without command blocks. The Midterm prompt, inline suggestions and syntax highlighting require zsh.

## By design

Midterm leaves AI and accounts to your agents. It has no telemetry or native macOS tabs.

## Updating Midterm

Midterm checks GitHub when it starts and every six hours. Set `check_updates = false` to disable these automatic requests. You can still check manually from the command palette. Click **Update** to download, verify and restart. Save your work first because running shell processes stop during a restart.

On macOS, Midterm checks the ZIP checksum, app version, Developer ID and Gatekeeper assessment. On Windows and Linux, it checks the OpenPGP signature with `gpgv` and matches the package checksum to the signed manifest. If the verifier is unavailable or the installation is read-only, use the manual download. For Linux packages managed by apt, dnf, zypper or pacman, update with the package manager.

## Windows

### Install and verify Midterm on Windows

Midterm runs natively on Windows 10 version 1809 or later and Windows 11. Download the MSI installer or portable EXE from [GitHub Releases](https://github.com/midudev/midterm/releases/latest). Choose **x64** for Intel or AMD and **ARM64** for Windows on ARM.

The MSI installs for your account under `%LOCALAPPDATA%\Programs\Midterm`, adds a Start menu shortcut and registers Windows notifications. Close Midterm before installing an update. The portable EXE runs directly. Both keep data in `%LOCALAPPDATA%\midterm` and settings in `%APPDATA%\midterm\config.toml`.

The Windows files do not carry an Authenticode signature. To verify the download, get `SHA256SUMS-windows` and `SHA256SUMS-windows.asc` from the same release. With GnuPG, import the [public key](https://github.com/midudev/midterm/blob/main/assets/linux/midterm.asc) after checking the fingerprint `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F`. Verify the signature and match the SHA-256 hash of your file to the signed entry.

```powershell
gpg --verify .\SHA256SUMS-windows.asc .\SHA256SUMS-windows
Get-FileHash .\Midterm-*-windows-x64.msi -Algorithm SHA256
```

### Choose a shell

Press `Ctrl+Shift+P` and search for the shell. Midterm prefers PowerShell 7 and falls back to Windows PowerShell. To set the default in `config.toml`, use `shell = "pwsh"`, `"powershell"`, `"cmd"`, `"git-bash"`, `"wsl"` or `"wsl:Ubuntu"`. Git Bash requires Git for Windows. WSL requires a registered distribution. PowerShell with PSReadLine and Git Bash support command blocks. CMD and WSL open plain shell sessions.

Use `--shell` for a separate session that leaves your saved workspace intact.

```powershell
$midterm = "$env:LOCALAPPDATA\Programs\Midterm\midterm.exe"
& $midterm --shell cmd --cwd "$env:USERPROFILE"
& $midterm --shell git-bash
& $midterm --shell wsl:Ubuntu
```

The keyboard uses the [Linux shortcuts](#linux-shortcuts). Midterm uses Direct3D 12 and falls back to CPU rendering. Set `$env:MIDTERM_RENDER = 'cpu'` in PowerShell to force CPU mode. Links open in your default browser. WebKit panes, dictation, font ligatures, dropdown mode and background blur are only available on macOS. To work with agents and ports inside a Linux distribution, you can also run the [Linux build under WSLg](#linux).

## Linux

### Install on Linux and WSL2

Midterm supports x86_64 and ARM64 with glibc 2.35 or later. It needs a Wayland or X11 desktop. On Windows, use WSL2 with WSLg to run the Linux build.

The signed repositories at `pkg.midudev.com` provide updates through apt, dnf, zypper and pacman. Verify that the signing key fingerprint is `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F` before trusting the key.

For Debian, Ubuntu and WSL, download the key and check its fingerprint first.

```sh
curl -fsSLo midterm.gpg https://pkg.midudev.com/midterm/midterm.gpg
gpg --show-keys --fingerprint midterm.gpg
```

If it matches, add the repository and install Midterm.

```sh
sudo install -Dm644 midterm.gpg /etc/apt/keyrings/midterm.gpg
echo "deb [signed-by=/etc/apt/keyrings/midterm.gpg] https://pkg.midudev.com/midterm/deb stable main" |
  sudo tee /etc/apt/sources.list.d/midterm.list
sudo apt update && sudo apt install midterm
```

On Fedora and RHEL 10, compare the fingerprint when dnf asks you to accept the key.

```sh
sudo curl -fsSL -o /etc/yum.repos.d/midterm.repo https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo dnf install midterm
```

On openSUSE, zypper asks the same.

```sh
sudo zypper addrepo -f https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo zypper install midterm
```

On Arch Linux, the second command trusts only the key with that fingerprint.

```sh
curl -fsSL https://pkg.midudev.com/midterm/midterm.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key D2757C92046F49C9C3C24C8A718F01D0243D776F
printf '\n[midterm]\nServer = https://pkg.midudev.com/midterm/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu midterm
```

For a portable copy, download the AppImage or `.tar.gz` matching your architecture from [GitHub Releases](https://github.com/midudev/midterm/releases/latest). Verify `SHA256SUMS.asc` against `SHA256SUMS` with the same key and compare the file's SHA-256 digest. Make the AppImage executable or unpack the archive and run `bin/midterm`. If FUSE is unavailable, launch the AppImage with `APPIMAGE_EXTRACT_AND_RUN=1`.

### Building from source

On Debian, Ubuntu and WSL2 with WSLg, install the build dependencies and run the installer in the repository.

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev
./scripts/install-linux.sh
```

The installer puts the binary in `~/.local/bin/midterm`, Hack in `~/.local/share/midterm/fonts` and adds a desktop entry and icon. Use `PREFIX` for a different location. To remove the installation, run `./scripts/install-linux.sh --uninstall`. This preserves your configuration, saved sessions and other user data.

WSLg reads Start menu entries from system directories, so the installer also copies a desktop entry with an absolute icon path to `/usr/local/share/applications`. This step may ask for your sudo password.

At runtime, Midterm loads fontconfig, FreeType, OpenSSL and either Wayland or X11 libraries. On a fresh WSL installation, install the libraries for your display server.

```sh
# Wayland / WSLg
sudo apt install libwayland-client0 libwayland-cursor0 libxkbcommon0
# X11
sudo apt install libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 libxkbcommon-x11-0
```

If you see boxes instead of Chinese, Japanese or Korean characters or emoji, install fonts that include them, then reopen Midterm. On Debian and Ubuntu, including under WSL, you can use `sudo apt install fonts-noto-cjk fonts-noto-color-emoji`.

Midterm tries hardware Vulkan through wgpu when opening a Linux window. Without a compatible GPU or driver, it uses the built-in CPU renderer. Set `MIDTERM_RENDER=cpu` to skip Vulkan or `MIDTERM_RENDER=gpu` to test Vulkan even with a software adapter.

### Platform differences

| Feature | macOS | Linux |
|---|---|---|
| Rendering | Metal for bursts and CPU for single frames | Vulkan (wgpu) or CPU (softbuffer), depending on the available hardware |
| Cursor and activity | Core Animation | The cursor blinks without fading. The CPU renderer repaints only the affected tiles. |
| Menus | System menu bar | Shortcuts and the command palette |
| Browser | Built-in WebKit | System browser. Agents have no `browser_*` tools. |
| Font ligatures and dropdown mode | Supported | Unavailable |
| Dictation | SFSpeechRecognizer | Unavailable |
| Notifications | UserNotifications | `notify-send` or Windows notifications via PowerShell on WSL |
| Folder picker | NSOpenPanel | `zenity` or `kdialog` |
| Clipboard | Text, files and images | Text, files (`text/uri-list`), and images (`image/png`) via Wayland (`wl-paste`) or X11 (`xclip`) |
| Idle time for remote control | Whole desktop | Midterm only |
| Reduced motion | System accessibility settings | GNOME `gsettings` |
| System language | `AppleLocale` | `LC_ALL`, `LC_MESSAGES` or `LANG`, then `LANG` from `/etc/default/locale` or `/etc/locale.conf` |
| Translucency | Supported | Opaque windows |
| Quit | Stops remaining pane processes | Closing each terminal sends SIGHUP to its processes |

### Linux shortcuts

Ctrl+Shift replaces ⌘ because the desktop or Windows may intercept Super. Ctrl alone still reaches the shell, including Ctrl+C and Ctrl+D.

| macOS | Linux | Example |
|---|---|---|
| ⌘ | Ctrl+Shift or Super when available | Ctrl+Shift+T opens a space. Ctrl+Shift+C and Ctrl+Shift+V copy and paste. |
| ⇧⌘ | Ctrl+Shift+Alt | Ctrl+Shift+Alt+T starts an agent session. |
| ⌥⌘ | Ctrl+Alt | Ctrl+Alt+D splits right. |
| ⌃⌘ | Ctrl+Alt, or F11 for full screen | Ctrl+Alt+0 equalizes panes. |
| ⌘+click | Ctrl+Shift+click | Open a link. |
