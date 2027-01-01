# OmpDeck

A native desktop home for omp — persistent coding sessions, parallel agents, and a phone companion.

<p align="center">
  <a href="https://github.com/lavinhoque33/omp-deck/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/lavinhoque33/omp-deck"></a>
  <a href="https://github.com/lavinhoque33/omp-deck/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/lavinhoque33/omp-deck/ci.yml?branch=main&amp;label=CI"></a>
  <a href="#license"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue"></a>
  <a href="#requirements"><img alt="Platforms: Linux | Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20Windows-blue"></a>
</p>

<img src="docs/images/hero.png" alt="OmpDeck's chat view in the Slate Ink style: project sidebar, an omp session drawn as a native conversation with tool cards, and the status bar" width="100%">

OmpDeck is a native Rust / GPUI desktop app for [`omp`](https://github.com/can1357/oh-my-pi) (oh-my-pi),
the coding-agent TUI, with a project sidebar and session tabs that show omp as a native chat view (the default)
or as a fully interactive terminal.
Sessions run outside the app in a dedicated tmux server or OmpDeck's own session host, so closing a tab
or the whole app leaves omp running.
It runs on Linux and Windows 10 (1809+) / 11, with arm64 builds on a best-effort basis.
A shipped phone companion lets you work with the same sessions through a self-hosted, end-to-end encrypted relay.

**Status:** A young project (first release: October 22, 2026), developed and used daily on Fedora KDE Plasma
(Wayland). Windows runtime is verified in GitHub Actions CI; macOS is not supported.
[Bug reports are welcome](https://github.com/lavinhoque33/omp-deck/issues).

## Screenshots

<table>
  <tr>
    <td><img src="docs/images/split.png" alt="Two omp sessions side by side in split view, both in the chat view" width="100%"><br><b>Split view</b> — work across sessions.</td>
    <td><img src="docs/images/agents.png" alt="Agents dashboard with session and subagent activity" width="100%"><br><b>Agents dashboard</b> — follow parallel work.</td>
  </tr>
  <tr>
    <td><img src="docs/images/model-picker.png" alt="Model picker with favorites, model roles and thinking levels over the chat view" width="100%"><br><b>Model picker</b> — switch model and thinking.</td>
    <td><img src="docs/images/terminal.png" alt="The same session in the terminal view, showing omp's own TUI" width="100%"><br><b>Terminal view</b> — omp's own TUI, one switch away.</td>
  </tr>
  <tr>
    <td><img src="docs/images/tree.png" alt="Session tree with conversation branches" width="100%"><br><b>Session tree</b> — navigate and fork.</td>
    <td><img src="docs/images/sessions.png" alt="Session manager with sortable session records" width="100%"><br><b>Session manager</b> — inspect and organize.</td>
  </tr>
  <tr>
    <td><img src="docs/images/changes.png" alt="Changes panel showing a diff and review comment next to the chat view" width="100%"><br><b>Changes</b> — review and send feedback.</td>
    <td><img src="docs/images/palette.png" alt="Command palette listing OmpDeck actions" width="100%"><br><b>Command palette</b> — find any action.</td>
  </tr>
  <tr>
    <td><img src="docs/images/styles.png" alt="The chat view in the Blueprint, Neon, Ember and Phosphor styles" width="100%"><br><b>18 styles</b> — Blueprint (default), Neon, Ember and Phosphor shown.</td>
    <td><img src="docs/images/mobile-access.png" alt="Mobile access settings with relay and paired phone" width="100%"><br><b>Mobile access</b> — pair your phone.</td>
  </tr>
</table>

### Phone companion

<table>
  <tr>
    <td><img src="docs/images/mobile-sessions.png" alt="Phone session list" width="220"></td>
    <td><img src="docs/images/mobile-chat.png" alt="Phone conversation view" width="220"></td>
    <td><img src="docs/images/mobile-terminal.png" alt="Phone terminal view" width="220"></td>
    <td><img src="docs/images/mobile-agents.png" alt="Phone agents dashboard" width="220"></td>
  </tr>
</table>

Sessions, chat, terminal and agents on your phone — see [Mobile companion](#mobile-companion) for setup.

## Features

- **Session sidebar**: Browse persisted sessions by project and see every running session at a glance.

  <details><summary>More</summary>

  Projects stay alphabetical by folder name, even while agents in different projects produce output. Only the
  active tab's project expands automatically. Within each project, bookmarks come first; within the bookmarked
  and unbookmarked sections, live sessions follow the Running dock's order (in a turn or waiting for input first,
  by turn start; then idle, by latest activity). Once ranked, sessions keep their relative places
  until a turn starts or ends. The Agents dashboard and Session Manager's default activity sort
  follow that order too. Stopped sessions follow by last file update.
  Each session hangs off its project folder on a branch line, with its title, relative age
  and a status marker on the branch (running, the tab's working spinner or needs-input badge), worktree branches on a
  second line. The folder scope sits at the top with the filter box; a resizable, collapsible **Running** dock at the
  bottom lists every live session (open tabs have a window marker; ✕ or middle-click closes the tab, a
  tab-less one attaches on click). Background auto-refresh and context menus (open, copy/move to another project,
  copy path/id/resume command, "Restart session" for running sessions, "Stop session process", and "Delete
  session…"). Deleting is permanent: it removes the session file and its subagent transcripts and artifacts
  (stopping a running session first) and cannot be undone.

  </details>

- **Tabs**: Keep interactive sessions in tabs that re-attach on the next launch.

  <details><summary>More</summary>

  Open, focus, middle-click close, reopen the last closed tab. Each tab shows omp's state: a
  spinner while the agent works and an amber "!" badge with a tinted tab when it waits for your input,
  also on background tabs. Right-clicking a tab (or its Running dock row) shows "Close tab" plus the
  session's full sidebar menu. Closing a tab detaches; "Stop session process" stops omp.
  Tabs re-attach to their live sessions on the next launch. Optional idle parking is described below.

  </details>

- **Terminal fidelity**: An embedded terminal supports modern input, clipboard, links and inline images.

  <details><summary>More</summary>

  Truecolor, wide/emoji cells, mouse reporting, bracketed paste, OSC 52 clipboard,
  clickable hyperlinks and plain URLs (Ctrl+click), a right-click copy / paste / link menu,
  kitty CSI-u / modifyOtherKeys key encoding, inline image previews (omp's kitty
  graphics images, shown through Unicode placeholders).

  </details>

- **Session status bar**: Inspect context, model and cost, with Handoff, Compact and Shake one click away.

  <details><summary>More</summary>

  Model, thinking effort, path, git state, context meter, tokens and cost, plus a
  model picker and actions (handoff, compact, shake, fork, rename, plan, retry, stop, export).
  Shake runs omp's `/shake` to drop tool results/large blocks, images or thinking from the context.
  With omp 19.5.1 or later, **Stop** before the first output takes back your prompt, images and queued input.
  Check the editor before sending again. Once output has started, Stop interrupts the turn instead.
  With omp 19.8.4, the model picker follows the session's role presets and can switch to a smaller context
  window without clearing your draft. omp handles any necessary compaction on your next prompt.
  After a push, a chip beside the git chip shows the branch's GitHub runs. Click it to open a run, or to have
  OmpDeck tell the session once when they end, so its agent can go on. That request is forgotten when the
  session or the OmpDeck gateway restarts. It needs the GitHub CLI (`gh`), logged in.
  When a run failed, the same menu has **Show what failed in CI**: the failed jobs and steps with the end of their
  logs. You can copy them or add them to your message; nothing is sent by itself.
  When dictation is enabled in omp, hold its configured key in chat to speak and release it to stop.
  For a `/live` call using your phone instead, tap **Voice** and allow one call before sending `/live`.
  The phone sends audio directly to the voice provider. Leaving the chat disconnects it.
  On the phone, you can copy the idle desktop draft into the phone composer. Images stay on the desktop;
  copying doesn't send the message or clear either editor.
  On compatible sessions, the phone can also add notes to any option, attach images to text answers,
  search live choices, and request changes to a plan. In the session tree, **Go here** can summarize
  the branch you leave and recover the selected prompt's images along with its text.

  In desktop chat, pasted text goes through omp's secret checks and large-paste menu. Pasting a
  command prefix such as `!` doesn't run it. Click a paste chip to inspect or edit it. For a mixed
  clipboard, omp checks each text fragment separately and keeps the parts in order.
  Messages you send or steer from the desktop composer or the phone get the same secret check on sessions with
  live control: **Protect** keeps the value out of the conversation, and nothing is sent until you answer.
  In chat view, click a `/tan` or `/btw` heading to send follow-ups there. Click outside to return to Main.
  Hover a running job to show its details or cancel it. `/rewind` highlights the selected turn and dims later turns.
  Hovering the context meter shows omp's `/context` breakdown (system prompt, tools, skills, messages, free space,
  auto-compact buffer, per-tool schema sizes) for tabs running with live control.
  Changing the model or thinking effort from the picker, the palette or the phone leaves a half-typed message in omp's
  composer untouched (no "discard draft?" question) for tabs running with live control; only a switch that first needs
  compaction still goes through omp's `/switch`.
  If omp plans to compact the conversation on the next send, chat view shows **Compact on send**
  above the draft. `Shake <64k` means a target of fewer than 64,000 tokens, not text in your message.
  Click the chip or press Backspace at the start of the draft to cancel that compaction.
  The model picker shows IQ, output tokens/sec, context size and token rates where available.
  Hover a model for output limits, cache-read pricing, input modalities, reasoning support and
  speed measurement details. Locally measured speed takes precedence over catalog estimates (`~`).
  Press **Ctrl+L** on a model, or **Edit limits**, to set where it compacts (`600k` or `80%`) and how large its
  context window is, each with a reset. The picker shows the point omp really uses. Running sessions follow at once.
  The window is written to omp's `models.yml`: only that value changes, and the old file is kept as a backup.
  Hover the session cost for recorded input/output/cache costs and token counts, split between
  assistant replies and side-model calls; older records without itemized costs are marked partial.

  </details>

- **Usage**: Track provider quotas, activity and costs, and manage logged-in accounts.

  <details><summary>More</summary>

  omp's `/usage` as a native view (Ctrl+Shift+U or the status-bar usage chip): remaining quota
  per provider and window with reset times, a year of activity as a heatmap, and top models by cost.
  The status-bar quota chip follows the account omp selected for the focused tab, not the last account
  viewed in Usage. When several accounts could apply and the active account is unknown, the chip does
  not guess from login order.
  Under each limit, a line says where the present pace leads: about how much will be left at the reset, or about when
  it runs out and how long before the reset. Early in a window, or when the last reading is old, it says that there is
  no estimate instead. It is a forecast only: OmpDeck never switches accounts because of it.
  In **Accounts**, click **Prefer everywhere** for the global default or **Prefer here** for the
  focused tab’s project. These change omp’s persistent OAuth priority, not the tab’s pin. omp still checks quota, reserve and eligibility;
  a healthy existing session does not necessarily switch. A project override stores a copy of the policy
  list in `.omp/config.yml` (account identifiers, never tokens); review it before sharing that file.
  Remove the project’s `auth.accountPolicies` override to inherit future global order changes again.
  Use the order, reserve and reclaim controls for finer tuning, or **Pin** to choose an account for this
  session. For providers with several API keys, omp chooses the key itself (no order or pin).

  </details>

- **Session bookmarks**: Click the bookmark on a sidebar row or session tab, or right-click and choose **Bookmark session**. Open **Session manager → Bookmarks** (`Ctrl+Shift+S`) to find, open or remove bookmarks across projects. These are the same pins used by omp’s `/resume`.
- **Session manager**: Sort, filter, move or delete sessions and inspect or kill selected running processes.

  <details><summary>More</summary>

  Ctrl+Shift+S, the ⋯ menu, the sidebar button or a project's "Manage sessions…" opens every
  omp session on the machine, including empty ones the sidebar hides, in a sortable table with its disk size
  (session file plus attachments and subagent transcripts, i.e. what deleting it frees), prompts and turns, tokens,
  cost (including subagents), model, created and last activity, and badges for running, open in a tab, last turn
  failed, fork and missing folder. Filter by text, age, size, empty, missing folder or running; pick sessions
  (Shift+click for a range) and **Delete**, **Copy to** or **Move to** another folder in one go. The **Running** view
  lists every session process with the memory it uses (the whole process tree) and the tmux server's own; select
  sessions and **Kill** only those.

  </details>

- **Agents dashboard**: Follow session and subagent activity from searchable cards.

  <details><summary>More</summary>

  Ctrl+Shift+A or the status-bar Agents chip shows one card per open tab and per session still
  running in the background, with its state (working, needs input, idle, ended), model, context use, cost,
  tokens, changed files and last reply; expand a card to see its subagents and open their transcripts (running
  subagents are listed first; transcripts render tables, links and image previews like the chat view, and their text
  can be selected and copied). Search and filter by state; click a card to jump to that session.
  Subagent rows show cost, time, requests, tool calls, tokens, a context bar, the model role (SLOW, SMOL, TASK, …),
  unread messages and, in the flat view, the agent that spawned them; the subagent header totals them. **Open in chat
  view** (eye button, row menu, transcript popup) shows a subagent's live conversation in its session's chat tab, the
  way omp's agent hub does: what you type goes to that subagent, and Esc (or "main") returns to the main session.
  While a subagent is shown, OmpDeck's own commands (model switch, compact, review Send, …) are held back so they never
  reach it. The **Activity** tab lists the responses, tool calls, errors, messages and lifecycle events of a session's
  subagents, filterable by kind, agent or subtree and searchable; Follow keeps it at the newest event, and clicking an
  event opens the transcript at it.
  The **Timeline** tab shows the same session over time: the main session, each subagent and their background jobs on
  lanes under one clock, with thinking, tools, waits, failures and how long each took. Drag or scroll sideways to move,
  Ctrl+scroll to zoom, arrow keys to go from step to step, `F` for the failure before; double-click or Enter opens the
  step where it was made. A dashed outline and "≈" mark times the transcript does not tell exactly.
  For tabs running with live control, **Clean up** stops and deletes every subagent that is not running, **Select**
  lets you tick subagents (Shift+click for a range) and **Delete** them, and each row has a delete button on hover.
  Deleting is permanent: omp stops tracking the agent and its transcript, output and nested agents are removed.

  </details>

- **Orchestration**: Plan dependent sessions, review their results together and spot worktree conflicts before merging.

  <details><summary>More</summary>

  Open **Agents → Orchestration** (Ctrl+Shift+A) or search the palette for “Orchestration”.
  Ask the parent agent to run a fan-out, for example: “Start backend and desktop in parallel.
  After both finish, start an integration review; verify only after the review succeeds.”
  With `ompdeck_fan_out`, the review task specifies `"after": [1, 2]` and verification specifies
  `"after": [3]`. Numbers refer to the original task list, starting at 1. The dashboard shows
  which steps are waiting, running or blocked, the replies, costs and decisions that need you.
  Success means omp completed the requested turn normally, not that the code passed tests.
  Each worktree starts from the selected base, not an automatic merge of its prerequisites.

  A shared file is a reason to coordinate, not necessarily a conflict. Check the separate
  conflict warnings before using **Finish**. The parent can use `ompdeck_child_changes` with
  its child's handle to read a bounded diff without opening a tab. A linked worktree includes
  branch changes; a shared checkout shows local edits only. Both include work by anyone
  editing that checkout. Turn the tool off in **Settings → Agent tools**.

  If the gateway restarts, it recovers plans and background waits. A launch or delivery whose
  outcome is unknown is not repeated. Interrupted finishes show their last stage; inspect the
  branch and running session before asking to finish again. Restart older sessions to load the new tools.

  </details>

- **Split view**: Arrange two to four sessions side by side, stacked or in a grid.

  <details><summary>More</summary>

  Show two to four tabs side by side, stacked or in a grid (tab or sidebar menu "Open in split
  right / down", or the command palette); each pane is a full terminal, Ctrl+Alt+Arrow moves between panes, and
  the status bar follows the focused pane. The layout is restored on the next start.
  Ctrl+Shift+M, a double click on a pane's header or its arrows button shows one pane alone and brings the layout back.

  </details>

- **Chat view**: Read and drive an omp session as a native conversation instead of a terminal.

  <details><summary>More</summary>

  Sessions open in the chat view by default (since 0.25.1; an existing config switches once on upgrade). Settings →
  General → "Open sessions in" switches the default back to Terminal, and "Open in terminal" / "Switch to terminal
  view" in the sidebar menus open one on demand. In the chat view omp describes its UI to
  OmpDeck (omp's Tern Surface Protocol), which draws it natively: your messages as bubbles, replies as formatted
  text, tool calls as cards with output, thinking, todos, approvals, questions, the model picker and slash
  commands, in the colors of the active style. Replies show LaTeX math, colored text and Mermaid diagrams.
  When a reply ends with numbered options, buttons above the composer answer it, one or several at once
  (**Pick several**), here and on the phone. Your draft stays as it is.
  Once the answer is there, the steps before it become one line ("Worked for 39s · 12 steps · +40 −3"). Click it to
  open them, or switch this off in Settings → Appearance → "Fold finished work".
  **Review changes** on that line shows everything those steps edited, file by file, as it was at the time, whatever
  the files look like now. Each part leads back to its step; edits whose patch was not recorded in full say so.
  Select text in the conversation or in a diff and choose **Add to message** (Ctrl+Alt+Shift+L) to put it into your draft
  with its file and line numbers. Nothing is sent until you send it.
  Chat uses a local draft until you send or insert it into omp. Links in a question and its answers open on click.
  In an omp question, choose **Note** beside an answer to add a multiline note without selecting that answer.
  Choose **Save note** to return to the form. "Switch to chat / terminal
  view" on an open tab restarts that session in the other view, only while omp is idle. Chat sessions always run in
  the OmpDeck session host (not tmux), which keeps the conversation while no window shows it and restores it when you
  reopen the tab.

  In the chat view, omp's own screens for settings (`/settings`, `/advisor configure`), the session model picker
  (Alt+P, `/switch`), usage (`/usage`, `/usage reset`), resuming (`/resume`, `/resume @claude`/`@codex`) and the
  session tree (`/tree`) open OmpDeck's versions instead. `/resume @agy` stays in omp's import picker.
  OmpDeck's screens cover plugins (enable, features,
  settings), advisors (WATCHDOG.yml), model roles and the task-agent model, saved rate-limit resets, resume in place,
  pins, renames, Claude Code / Codex imports, branch summaries, labels and re-answering an ask. omp's agent hub (Alt+A,
  Ctrl+S, `/hub`, the agents status segment) opens the agents dashboard. omp's background jobs sheet (`/jobs`) stays
  omp's, with each task job's model and thinking level added; the job rows of `wait` cards show them too, and a Task
  card running one agent names that agent with its type, model and thinking level in its header. The terminal view
  keeps omp's own screens.

  </details>

- **Session tree**: Browse conversation branches, preview any entry, fork and navigate with recorded cost context.

  <details><summary>More</summary>

  Ctrl+Shift+B shows the conversation as a timeline of turns: your prompts, replies and (with the Default / All
  filters) tool calls, beside a branch graph. Selecting an entry previews its full content on the right — the
  prompt, the reply with its tool calls, or a tool call with its result — with its time, model and the recorded
  cumulative cost **before** that entry, across all branches (compaction does not reset it; missing or unreadable
  earlier usage is marked with `≥`; unrecorded live subagent spend is not included). Go here, Summarize & go, Fork,
  Label, Re-answer and Copy sit under the preview and as hover buttons on each row; a running branch summary can be
  cancelled (Esc) and the tree stays open. Like omp's `/tree`, the initial filter follows omp's `treeFilterMode`
  setting when you set it, and Ctrl+C or Esc closes the tree.

  </details>

- **omp updates and settings**: Update omp and search every `omp config` key in a native editor.

  <details><summary>More</summary>

  Update check badge, update actions, and a searchable editor for every `omp config` key.
  Settings (the title-bar gear, or "Settings" in the palette) opens as a large window over the app, like the session
  tree; Esc, ✕ or a click outside closes it and you are back on the tab you were on.

  </details>

- **Settings → Handoff**: Turn on **Use custom handoff models**, then **Add session model**.
  Pick the session model first and the model that should summarize it second. Each rule has
  its own ordered fallbacks, thinking levels and optional **Use session model as last resort**.
  The first entry is primary. Move entries up or down to change priority. Inherit uses the
  session's thinking level within the target's capabilities. Providers that require
  reasoning may use their lowest tier for Off. Unlisted models keep omp's
  behavior. Turning routing off keeps the rules.
  - Manual, automatic and background handoffs use the rules at generation time. They don't
    switch the conversation model or change normal compaction. Restart sessions launched
    before this feature to load the extension.
  - **Full handoff context** appears when custom handoff models are enabled. It defaults
    to on and applies only when a **different model** handles the handoff. The session
    model always uses omp's native context and effort, even when selected explicitly or
    used as a last resort. For a different model, the setting restores available content
    trimmed by Shake, including readable thinking, tool results and images, for this request
    only. It does not reopen other branches, cleared history or older compactions. Turn it
    off to send the reduced context. Restored content can increase cost or require a larger
    model window. A target that cannot fit the input is skipped, not given a shorter version.
    The notice counts restored messages before provider conversion. Providers can still omit
    content; a text match in the outgoing request does not guarantee inclusion in the summary.
  - Every target may receive the session context. A different provider or model may charge
    for the entire uncached input. Missing credentials, insufficient context and failed
    generations advance to the next target. A notice identifies the generator and fallback.
    With no usable target and session fallback off, handoff fails without replacing history;
    omp's automatic maintenance may still try another configured compaction method.

- **Task agents**: Configure built-in agents and create or customize your own.

  <details><summary>More</summary>

  Settings → Agents, or "Settings: Agents" in the palette shows omp's built-in agents (task,
  scout, reviewer, …) and every custom one omp finds, yours (`~/.omp/agent/agents`) and each project's
  (`.omp/agents`, including those in its subfolders up to three levels down, which apply to sessions started in that
  subfolder). Enable or disable any agent (`task.disabledAgents`). Choose a **Primary** model, then **Add fallback**
  to give omp alternatives in priority order. Each entry has its own thinking level. Move an entry up or down
  to change priority; removing the primary promotes the first fallback. Built-ins are read-only: set their models
  in `task.agentModelOverrides` (role aliases such as `@smol` show the model the role is set
  to) or **Customize** it, which copies it into your agents or a project's, where the copy replaces it. **New
  agent** creates a custom agent for you or for any project with sessions. For custom agents, the picker saves
  the ordered list in the file's `model` field. Remove the last model to inherit the session model. You can also
  edit the system prompt (Ctrl+S saves) or delete the file (deleting a copy brings the built-in back).
  Files omp skips, agents that replace others and model overrides in omp's config are marked. Changes apply
  to the next task an agent runs, in running sessions too.

  **Settings → OMP overrides → Recover Claude access after resubscribing** installs an optional
  extension for the current omp profile, including command-line sessions. For a login blocked
  for at least an hour, it checks the matching Anthropic account for an active personal Pro or
  Max plan and allows one retry per week without clearing quota limits. Turn it off to remove
  the extension. Restart existing omp sessions after changing the switch.

  **Settings → Agent tools → Subagents → Honor configured subagent effort** is on by default.
  Each subagent then thinks at its own level on the primary model and on fallback, even when
  the parent’s is lower or off. It turns off omp’s **Cap Subagent Effort at Parent** in sessions
  OmpDeck starts, so it needs omp 19.8.7 or later. omp versions before the cap already behave
  this way. Turn off the switch to follow omp’s own setting. Changing it affects the next spawn,
  not subagents already running.

  </details>

- **Google Drive backup**: Back up and restore omp config and prompt history in a private Drive app folder.

  <details><summary>More</summary>

  Sign in with Google and back up your omp config (settings, models,
  custom agents, skills, …) and prompt history to a private Drive app folder, automatically when it
  changes or on demand, and restore it on any machine (Settings → Backup). See
  [below](#google-drive-backup).

  </details>

- **Server backup**: Use your own FTP, FTPS or SFTP server instead of Google Drive.

  <details><summary>More</summary>

  The same backups to your own FTP, FTPS or SFTP server instead of Google Drive
  (anonymous or password login, SFTP key files, trust-on-first-use fingerprints). One destination is
  active at a time. See [below](#server-backup-ftp-ftps-sftp).

  </details>

- **Project sync**: Back up project configuration, sessions and memory, then restore them to any folder.

  <details><summary>More</summary>

  Back up chosen project folders' `.omp` folder, omp sessions and omp's project memory
  to the active backup destination (Google Drive's private app folder or your server; Settings → Sync, or
  right-click a project in the sidebar), and
  restore them into any folder on any machine, picking which sessions come back; restored sessions keep their
  original age, and sessions that already exist locally are kept, overwritten or added as a copy, as you choose.
  See [below](#project-sync).

  </details>

- **Worktree sessions**: Run parallel agents in isolated git worktrees and finish or park their work safely.

  <details><summary>More</summary>

  Run several agents on one repository in parallel, each in its own git worktree
  and branch: start a session in a new worktree, move a running session into one, finish it (the agent
  merges following the project's own rules) and let OmpDeck remove it once it is merged. See
  [below](#worktree-sessions).

  </details>

- **Notifications**: Get in-app and desktop alerts for completed turns, errors, attention and session exits.

  <details><summary>More</summary>

  When a tab finishes a turn (or stops with an error), needs your attention or exits, the
  bell in the title bar shows a count and lists it (one entry per tab; opening the tab clears it). By default the
  bell also records it for the tab you are looking at (stays until you look away and back, the next turn starts,
  or you dismiss it; switch off with "Also when I'm looking at the tab"). OmpDeck also shows a desktop
  notification for tabs not in view (KDE/GNOME notifications on Linux, toasts on Windows); clicking either
  brings OmpDeck forward on that tab. Desktop pop-ups by default only while the OmpDeck window is not focused.
  It also works while the window is minimized or on another desktop. omp's own notifications (bell,
  `notify-send`) are turned off inside OmpDeck, so you get one, not two. The gear in the bell's popover opens
  Settings → OmpDeck → Notifications. On Linux the desktop notification also asks the notification server for a
  sound from your sound theme (a finished turn, attention, an error and a session end each have their own);
  switch it off with "Play a sound".
  **GitHub runs** also tells you when the CI or release runs of something you pushed from this computer end, or
  as soon as one fails. It needs the GitHub CLI (`gh`), logged in. On the phone it is off until you turn it on.

  </details>

- **Changes panel**: Review diffs, manage git changes and send line-level feedback to omp.

  <details><summary>More</summary>

  Ctrl+Shift+G, or click the git chip in the status bar: the active tab's git changes,
  grouped into conflicted, staged, changed and untracked files, with a diff view, stage / unstage, discard,
  delete untracked files (both confirmed first) and copy the whole diff. You can also stage or unstage a single hunk,
  or only some lines: drag over them and choose **Stage lines**. The form under the diff commits what is staged
  (Ctrl+Enter); your git hooks run, and what a failing one says is shown with your message kept.
  Click a diff line (Shift+click for a
  range) to leave a review comment; **Insert into omp** puts all comments with file and line references into
  omp's input for you to edit, **Send** submits them when omp is idle.
  The menu at the top chooses what you review: the uncommitted changes, everything since the branch left its base, or
  one commit. Comments stay until omp has them, also after a restart and on the phone, and move along with
  their lines when the file changes. One whose lines were changed or deleted says so.
  Tick files as you review them: `R` marks the open file and goes to the next one, `N` only goes on, `Shift+R` takes a
  mark back, and reviewed files can be hidden. Marks are kept like comments, also on the phone, and a file that changes
  afterwards counts as not reviewed again. While reviewed files are hidden, the buttons for a whole section (Stage all,
  Discard all …) are not shown, because they would reach files you do not see.

  </details>

- **Files panel**: Read a project's files and search them without leaving OmpDeck.

  <details><summary>More</summary>

  Ctrl+Shift+F, or **Files** in Session details. Type a text to search the project (**Aa** matches the letter case, **\\b**
  whole words, **.\*** takes a regular expression), switch to **Names** to find a file, or type a place like
  `src/app.rs:12` to go there. Files that git ignores are left out. The panel follows the active tab's folder; the pin
  keeps it on one project.
  An open file shows what changed since the last commit in its margin: F7 and Shift+F7 go from change to change, and a
  button opens its diff. Ctrl+F searches in the file. Select lines and choose **Add to message** to put them, with path and line
  numbers, into your draft. Files an answer links to and the files of tool cards open here too. The panel only reads: use
  its button to open a file in your own editor. The phone app does not have it.

  </details>

- **Browser panel**: Watch the page omp's agent is working in, and click, type and scroll in it yourself.

  <details><summary>More</summary>

  Ctrl+Shift+O, or click the page's chip in the status bar while the agent has one open. The page appears beside the
  conversation, live, in the same place as the Changes panel. Click it to take the keyboard: log in, fill in
  a field or correct the agent, then let it go on. The panel says when the agent is using the page.
  Back, Forward, Reload and the address field work as in a browser, and copy and paste go through your clipboard. Questions
  the page asks (confirm, prompt) and its dropdown lists appear in the panel. A page that wants a new window is offered
  to you: open it here, in your own browser, or ignore it. Closing the panel leaves the page open for the agent.

  The panel shows pages of the browsers omp starts itself (its WebKit and Chromium). A page the agent uses in your own browser is only
  listed. File choosers and date or color pickers cannot be shown; a date can be typed. The pictures stay on your
  computer and are not saved. The phone app does not show pages. Sessions started by an older OmpDeck need a restart first.
  Turn it off under **Settings → General → Show the agent's browser**.

  </details>

- **Project shell**: Open your own shell under the conversation, in the folder the active tab works in.

  <details><summary>More</summary>

  Ctrl+Shift+J, the terminal icon in the action bar, or the shell chip in the status bar. It is your normal shell
  (`$SHELL`; PowerShell on Windows), for checking a build, running a server or trying something by hand. The panel follows
  the active tab: another project or worktree shows its own shells. A shell only starts when you open one, and **+** adds
  another in the same folder. The ones you left in other folders are behind the "elsewhere" button.

  Hiding the panel or quitting OmpDeck does not stop a shell: a build or server goes on, and its output is there when you
  come back. It ends when you type `exit` or press the bin, which asks first while something is running. Removing a
  worktree is refused while a shell in it is busy or something started from another shell still runs there; an idle shell ends
  with the worktree.

  Ctrl+Shift+F in the shell searches its output: Enter goes to older matches, Shift+Enter to newer ones. Drag the panel's top edge to resize it,
  double-click the edge to reset it, or expand the panel over the conversation. Shells are not omp sessions: they appear in no
  session list, agents cannot see or use them, and the phone app does not show them.

  </details>

- **Command palette**: Find actions by name or jump straight to a tab, session or project.

  <details><summary>More</summary>

  Ctrl+Shift+K runs any OmpDeck action by typing part of its name: menus, session
  and project actions, model and thinking switches, settings pages. The **quick switcher** (Ctrl+Shift+E)
  jumps to an open tab, a session or a project.

  </details>

- **OmpDeck updates**: Download, verify and install new releases without losing running sessions.

  <details><summary>More</summary>

  OmpDeck checks for new releases (at startup and every 6 hours, can be turned off) and
  shows a title-bar badge; **Update and restart** downloads, verifies and installs the new version, then
  restarts OmpDeck with your tabs re-attached. The release before it is kept, so you can go back to it.
  See [below](#updating-ompdeck).

  </details>

- **Per-folder mode**: scope the sidebar to a single project folder.
- **Appearance**: Choose from 18 styles, with Blueprint as the default and matching terminal colors.

  <details><summary>More</summary>

  18 styles in a Settings gallery. The default is **Blueprint** (dot-grid canvas, square cards
  with a double rule, cyan accent, monospace labels). The other 15 dark styles are Zinc Contrast, Layered Depth,
  Teal Signal, Slate Ink, Mono Wire, Graphite Islands, Aurora, Obsidian Glass, Ember, Indigo Night, Phosphor,
  Neo-Brutal, Rosé Noir, Spotlight and Two-Tone Frame; the flat Neutral look and "Midnight neon" also come in
  light. The terminal colors follow the style, and a Comfortable density option is available (Settings → OmpDeck).
  "Separated panels" (on by default) shows the sidebar and main area as separate rounded, bordered panels, like VS Code.
  Integrated title bar (or native decorations), persisted window geometry and open tabs.

  </details>

- **Mobile companion**: Control the same sessions from a phone through your self-hosted encrypted relay.

  <details><summary>More</summary>

  Control your omp sessions from your phone through a relay you host yourself:
  conversations with send / steer / follow-up, image attachments, answers to omp's questions, a terminal view,
  agents, changes and review comments, worktrees, session manager, usage, omp settings, backups and push
  notifications. See [Mobile companion](#mobile-companion).

  </details>

OmpDeck never writes to the omp session store directly; changes go through omp's own CLI.

## Requirements

- **Linux** x86_64, Wayland or X11, with fontconfig; or **Windows** 10 (1809 or newer) / 11, x64
  (arm64 builds are published when they build).
- [`omp`](https://github.com/can1357/oh-my-pi) (required): on `PATH`, in `~/.local/bin` (Linux), or in
  `%LOCALAPPDATA%\omp` / `%USERPROFILE%\.bun\bin` (Windows). If it is missing, the installers install it, and
  OmpDeck shows an "Install omp" button (on the start screen, in Settings and in Usage) that runs omp's official
  installer (prebuilt binary, no admin rights) in a tab and picks omp up when it finishes, without a restart.
- Linux: `tmux` (optional). OmpDeck uses its own tmux server (`tmux -L omp-deck`) and never touches your
  default one. Without tmux it uses its own session host instead (see [Session backends](#session-backends)).

### Session backends

Each omp tab runs in a session that lives outside the app, so it survives closing the tab or OmpDeck:

- **tmux** (Linux default when installed): a dedicated, invisible tmux server `-L omp-deck`.
- **OmpDeck host** (always on Windows; on Linux when tmux is missing or when chosen): `omp-deck-host`, a small
  per-session daemon shipped next to `omp-deck`. It owns the session's pseudo-terminal (a ConPTY on Windows),
  keeps the screen and 50 000 lines of scrollback, answers terminal queries while no tab is attached, and
  restores the screen when a tab re-attaches. Sessions are reachable only by your user (a private socket
  directory on Linux; named pipes restricted to your account on Windows).

On Linux, Settings → OmpDeck → **Session backend** chooses Auto (tmux if installed, else the host), tmux or
OmpDeck host for new tabs; running sessions keep their backend. If neither is available, omp runs directly in
the tab, a banner says so, and sessions end with the tab.

### Compatibility and health

Open **Settings → OmpDeck → Health** to compare the installed omp with the version verified in
this build’s CI. Refresh checks the local runtime and running sessions without restarting anything.
A different version is not by itself a protocol failure. The host installed for new sessions can
differ from a host already running. A **Legacy** control extension predates revision reporting;
**Different build** means the session loaded a different extension from the gateway’s. Save drafts
before choosing **Restart…**: the conversation survives but unsent input and eval variables do not.

After an update, **Restart all idle** moves every idle session that still runs an older control
extension to the new one, without opening tabs. omp checks each session first: one that is working,
waits for you, has running jobs or holds an unsent draft is left alone, with the reason.

The mobile section shows the relay’s last contact with this gateway separately from its HTTP
version check. Reconnect a failed link or change the relay here. Paired Android apps report their
version when they connect; browsers and older clients may not provide one.

### Memory management

Settings → OmpDeck → General → **Memory management** applies only to this device. **Use omp
settings** (default) leaves omp’s subagent settings alone and keeps your existing **Park idle
detached sessions** switch (off by default; five minutes when enabled).

| Profile | Idle subagent timer | Idle agent target | Park idle detached sessions | Release hidden chat caches | Trim idle omp runtime | Low-memory response |
|---|---:|---:|---:|---:|---:|---|
| Performance | 7 min | 16 | Off | 15 min | Off | Off |
| Balanced | 1 min | 3 | 5 min | 5 min | 1 min 30 s | On |
| Memory saver | 15 s | 1 | 2 min | 1 min | 30 s | On |

**Custom** remembers your limits when you switch profiles. The timer and target can be turned
off independently. A parked subagent keeps its transcript and revives when messaged. The target
isn't a hard ceiling: omp skips busy agents and pending messages, so a burst of completions can
stay above target until another task finishes or the timer fires. Changes apply to new tasks in
OmpDeck, not existing timers or standalone omp. Releasing chat caches keeps your reading position
and folds.

**Trim idle omp runtime** returns memory a session no longer uses to the system. After a session
has worked and then stayed quiet for the set time (no turn, subagent, job or command running),
omp frees its unused memory and compiled code. Nothing is removed from the conversation, parked
subagents or eval kernels. The trim pauses omp for about a tenth of a second, and the next turn
starts slightly slower while code is compiled again. A session that has done nothing since its
last trim isn't trimmed again. Running sessions follow a profile change; **Use omp settings** and
Performance never trim.

With low-memory response on, at 10% available physical RAM or less, enabled limits tighten to
at most 15 seconds and one idle agent for new tasks, one minute for detached sessions,
15 seconds for hidden chat caches and 20 seconds for the runtime trim. Normal limits return at 15%. Changing the delay counts time
already spent idle. Disabled limits stay off.

**Parking a detached session** asks omp to exit normally while the gateway is running.
Reopening starts a fresh process on the saved conversation; variables held in eval (JS/Python)
kernels do not survive it. OmpDeck skips sessions with unsaved work, queued input, pending
extension dialogs, running eval cells, live jobs or child agents;
when omp refuses, the session is asked again every minute while it stays idle and detached.
Sessions without compatible live control keep running. In the sidebar’s **Running** dock, a
violet LED marks an active countdown. Hover the row to see the time until it is eligible to
park in violet, or an amber explanation (including omp's reason for refusing) when it is not
scheduled to park. Parking does not change the gateway’s lifetime.

`omp-deck-host ls|info <name>|dump <name>|kill <name>` inspect and stop host sessions from a shell.

## Install

OmpDeck uses **GPUI** on Linux and Windows. To upgrade an older desktop, choose
**Update and restart**. Your sessions, settings and shortcuts carry over.

**Linux one-liner** (installs the latest release into `~/.local`, no root):

```sh
curl -fsSL https://raw.githubusercontent.com/lavinhoque33/omp-deck/main/packaging/install.sh | sh
```

It also installs omp (omp's official installer, prebuilt binary into `~/.local/bin`) when omp is not found.
Make sure `~/.local/bin` is on your `PATH`.

**Windows one-liner** (PowerShell, no admin rights; installs into `%LOCALAPPDATA%\Programs\OmpDeck` with a Start menu
entry, and installs omp when it is not found):

```powershell
irm https://raw.githubusercontent.com/lavinhoque33/omp-deck/main/packaging/install.ps1 | iex
```

<details><summary>Installer options, packages, checksums and building from source</summary>

**Linux installer options** (pass after `sh -s --`): `--version <x.y.z>`, `--prefix <dir>`,
`--no-omp` (skip installing omp), `--uninstall` (removes OmpDeck only; omp stays).

**Release tarball**: download `omp-deck-<version>-x86_64-linux.tar.gz` from the
[Releases page](https://github.com/lavinhoque33/omp-deck/releases), extract it, and run `./install.sh`
(or `sh install.sh`).

**AppImage**: download `omp-deck-<version>-x86_64.AppImage`, then `chmod +x` it and run it.

**Debian / Ubuntu**: `sudo apt install ./omp-deck_<version>_amd64.deb`

**Fedora / openSUSE**: `sudo dnf install ./omp-deck-<version>-1.x86_64.rpm`

**Windows options**: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/lavinhoque33/omp-deck/main/packaging/install.ps1))) -Version x.y.z -NoOmp`
Use `-Uninstall` to remove OmpDeck. Alternatively download `omp-deck-<version>-x86_64-windows.zip`, extract it anywhere and run
`omp-deck.exe`; keep `omp-deck-host.exe`, `omp-deck-gateway.exe`, `conpty.dll` and `OpenConsole.exe` next to it.

Release assets come with `.sha256` files and a combined `SHA256SUMS`. Linux binaries are built on
Ubuntu 22.04 (glibc 2.35 or newer).

**Android:** download the signed `OmpDeck-<version>.apk` from the
[latest release](https://github.com/lavinhoque33/omp-deck/releases/latest), then open it on the phone to install
or upgrade. Android 8+ is required; native notifications also need Google Play Services and your Firebase setup.
See [the Android setup guide](docs/android.md). Existing app pairings survive upgrades.

**From source** (Rust stable, 2024 edition; on Debian/Ubuntu you need
`pkg-config libfontconfig1-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev`):

```sh
cargo install --git https://github.com/lavinhoque33/omp-deck omp-deck-gpui --locked
```

This installs only the binaries (`omp-deck`, `omp-deck-gateway` and `omp-deck-host`). For the menu entry and icon, use one of the
packages above.

</details>

### Updating OmpDeck

When a newer release exists, a title-bar badge "OmpDeck x.y.z" offers **Update and restart** (also in
Settings → OmpDeck and the command palette). The download is checked against the release's `.sha256`
file before anything is replaced; running sessions keep running and the tabs re-attach after the restart.

- `install.sh`, tarball and Windows installs (or any folder you can write to) are updated in place.
- The AppImage file is replaced with the new one.
- `.deb` / `.rpm` installs are updated through your package manager after your system asks for your
  password (`pkexec`); without `pkexec`, OmpDeck shows the command to run.
- Builds run from a source checkout (`cargo run`) never update themselves.

**Skip this version** hides the badge until a newer release appears; Settings → OmpDeck turns the
automatic check off.

An update keeps the release it replaces. If the new one gives you trouble, choose **Go back to x.y.z…** in
**Tools → Software updates** or in the update window. OmpDeck installs the kept release and restarts; sessions go on, and
tabs, drafts and settings stay, except settings only the newer release knows. The release you left is not offered again until
you check for updates yourself. Going back is refused when the older release cannot read files the newer one wrote or cannot connect to
a running session, and while OmpDeck is still busy with something; the message says what to do.
If the window does not start any more, close OmpDeck and run this in a terminal:

```
omp-deck-gateway rollback
```

Only the release before the installed one is kept, and you cannot go back to 0.42.0 or older. With a `.deb` or `.rpm` install, OmpDeck
may have to download the older package first or show you the command that installs it.

## Usage

```
omp-deck [OPTIONS] [FOLDER]

  [FOLDER]                Per-folder mode: show only the sessions of FOLDER (and below)
  --folder <dir>          Same as the FOLDER argument
  --sessions-root <dir>   Read omp sessions from <dir> instead of the default store
  -h, --help              Print this help
```

The default session store is `$PI_CODING_AGENT_DIR/sessions` if set, otherwise `~/.omp/agent/sessions`
(Windows: `%USERPROFILE%\.omp\agent\sessions`; `$PI_CONFIG_DIR` replaces `.omp`).

### Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+Shift+T | Reopen last closed tab |
| Ctrl+Shift+K | Command palette |
| Ctrl+Shift+E | Quick switcher: open tabs, sessions, projects |
| Ctrl+Shift+I | Needs You: every question waiting for you |
| Ctrl+Shift+N | Next session waiting for you, the longest waiting first |
| Ctrl+Shift+G | Changes panel |
| Ctrl+Shift+O | Browser panel: the page the agent has open |
| Ctrl+Shift+J | Project shell: open, focus, hide |
| Ctrl+Shift+F | Files panel: search and read the project; in the project shell, search its output |
| F7 / Shift+F7, Ctrl+F | In an open file: next / previous change, find |
| Ctrl+PgUp / Ctrl+PgDn | Previous / next tab |
| Ctrl+Shift+A | Agents dashboard |
| Ctrl+Alt+Arrow | Move focus between split panes |
| Ctrl+Shift+M | Show the focused pane alone, and back |
| Ctrl+Shift+Up / Down | Start of this answer, then the earlier ones / next answer, then the latest message |
| Ctrl+Shift+B | Session tree |
| Ctrl+Shift+= / - / 0 | Font larger / smaller / reset |
| Ctrl+Shift+C | Copy terminal selection |
| Ctrl+Shift+V, Shift+Insert | Paste |
| Shift+drag | Always select locally, even when the app uses mouse reporting |
| Ctrl+click | Open a hyperlink or a plain `http(s)://` / `mailto:` URL |
| Right click | Terminal menu: copy, paste, open / copy the link under the pointer |
| Drop files on the terminal | Paste their paths (omp attaches dropped images) |

Ctrl+C, Ctrl+X and Ctrl+V go straight to omp (omp uses Ctrl+V for image paste).

## Configuration and data

OmpDeck keeps its own settings, backup state and caches separate from omp's session store.
The paths and environment overrides below cover Linux and Windows.

<details><summary>Storage paths and environment variables</summary>

| Path | Contents |
| --- | --- |
| `$XDG_CONFIG_HOME/omp-deck/` (default `~/.config/omp-deck/`; Windows `%APPDATA%\omp-deck\`) | `state.json` (window, tabs, settings, Sync folders), generated `tmux.conf`, `google-drive.json` (Google sign-in, mode 0600), `project-sync.json` (last project backups on Google Drive, mode 0600), `backup-server.json` (the FTP/FTPS/SFTP server with its password or key passphrase, pinned fingerprint and sync state, mode 0600), `project-sync-server.json` (last project backups on the server, mode 0600), `ctl.key` (Windows: secret for the live-control pipes) |
| `$XDG_DATA_HOME/omp-deck/` (default `~/.local/share/omp-deck/`; Windows `%APPDATA%\omp-deck\`) | live-control extension loaded into omp tabs, `restore-safety/` (copies kept before a restore, from either destination; `project-*` for project restores) |
| `$XDG_CACHE_HOME/omp-deck/` (default `~/.cache/omp-deck/`; Windows `%LOCALAPPDATA%\omp-deck\`) | `project-sync/` temporary archives while a project backup or restore runs (removed afterwards), `host/` session-host logs |

Environment: `OMP_DECK_TMUX_SOCKET` / `OMP_DECK_HOST_NS` select a different tmux socket / host namespace
(name must match `omp-deck-test-[A-Za-z0-9_-]+`); `OMP_DECK_HOST_EXE` points at another `omp-deck-host`;
`OMP_DECK_CONPTY_FLAGS` overrides the ConPTY creation flags (Windows, troubleshooting);
`OMP_DECK_GOOGLE_CLIENT_ID` / `OMP_DECK_GOOGLE_CLIENT_SECRET` supply or override the Google OAuth
client for Drive backup; `RUST_LOG` enables logging.

</details>

## Google Drive backup

Back up omp configuration and prompt history to a private Google Drive app folder, automatically or on demand.
Restore with a preview of changes and local safety copies.

<details><summary>Google sign-in, backup contents, schedules and restore behavior</summary>

Settings → **Backup** → **Back up to** → **Google Drive**. **Sign in with Google** opens Google's consent page
in your browser, and OmpDeck receives the answer on a local `127.0.0.1` port. OmpDeck only asks
for access to its own hidden app folder on your Drive (`drive.appdata`) and your email address. It
cannot see your other Drive files. See the [privacy policy](PRIVACY.md).

**What is backed up** (from the omp agent directory, `$PI_CODING_AGENT_DIR` or `~/.omp/agent`):
`config.yml`/`config.yaml`, `models.yml`/`models.yaml`, `keybindings.yml`, `mcp.json`, `lsp.json`,
`AGENTS.md`, `SYSTEM.md`, `SYSTEM_TEMPLATE.md`, `APPEND_SYSTEM.md`, `TITLE_SYSTEM.md`,
`PERSONALITY.md`, `RULES.md`, the directories `agents/`, `commands/`, `extensions/`, `hooks/`,
`instructions/`, `managed-skills/`, `prompts/`, `rules/`, `skills/`, `themes/`, `tools/`
(`node_modules/` and `.git/` inside them are skipped), and the prompt history `history.db`, as a
consistent SQLite snapshot.

**What is not backed up:** logins and API credentials (`agent.db`), `secrets.yml`, sessions, logs,
caches, the model catalog (`models.db`) and other runtime state.

**Backups**: each backup is one `omp-backup-<UTC time>-<host>.tar.gz` with a manifest. **Back up
automatically** sets how often OmpDeck checks (Off, every 10 minutes (default), 30 minutes, hour, 6 hours,
day); it uploads only when the backed-up content changed. **Back up now** uploads at once. The newest 30
backups are kept (on Drive, and on a [server](#server-backup-ftp-ftps-sftp)).

**Restore…** lists the backups, newest first, with date, machine and size. After you pick one,
OmpDeck downloads and verifies it, then shows exactly which files will be replaced, added or
removed before anything changes. Before it overwrites anything, OmpDeck copies the current versions
to `~/.local/share/omp-deck/restore-safety/<time>/` (the last 5 copies are kept). Files are written
atomically. The synced directories are made identical to the backup, so local files that the
backup lacks are removed after being copied to the safety folder. The prompt history is restored
into the live database, so running omp processes keep working. Restart running omp sessions to pick
up the restored config.

**Sign out** revokes OmpDeck's access at Google and deletes the local sign-in. Builds made without
Google OAuth credentials show the Google Drive option as unavailable and the card as "not available in this build". Maintainers: see
[docs/google-drive-setup.md](docs/google-drive-setup.md).

</details>

## Server backup (FTP, FTPS, SFTP)

Use your own FTP, FTPS or SFTP server for configuration backups and project sync.
Choose one active destination in Settings → Backup; prefer SFTP or FTPS for encrypted transport.

<details><summary>Server setup, authentication, trust and backup layout</summary>

Instead of Google Drive, config backups and project sync can go to your own FTP, FTPS or SFTP server
(a NAS, a VPS, a router with a USB disk, …). One destination is active at a time: Settings → **Backup**
→ **Back up to** picks Google Drive or **FTP · SFTP server**, and everything else (the schedules,
**Back up now**, **Restore…**, the Sync page, the sidebar and palette entries) then works on that
destination and names it, for example **Back up to sftp://host…**. Google Drive is greyed out in builds
without a Google OAuth client; the server option is available in every build. Each destination keeps
its own sign-in or server and its own "already backed up" state, so you can switch back and forth;
the first backup after switching uploads. What is backed up, the schedules, restore and its safety
copies work as described in [Google Drive backup](#google-drive-backup) and [Project sync](#project-sync).

**Set up**: choose **FTP · SFTP server** and fill in the form:

- **Protocol**: **SFTP** (over SSH, default port 22), **FTPS** (FTP over TLS, explicit `AUTH TLS`,
  default port 21) or plain **FTP** (default port 21). The port follows the protocol until you change it.
- **Server**: host name or address, and port.
- **Anonymous login** (FTP and FTPS only): logs in as `anonymous`, for public servers that allow writing.
- **User name** and **Password**, or for SFTP **Key file** (**Browse…**; an OpenSSH or PEM private key:
  ed25519, ECDSA or RSA) with an optional **Key passphrase**. OmpDeck keeps the path to the key file, not a copy.
- **Remote folder**: where the backups go (default `omp-deck-backups`). It is created if missing and is
  relative to your login folder unless it starts with `/`.

**Connect** logs in, creates the folder if needed, writes and deletes a small probe file to prove write
access, and only then saves the server. A failure shows the reason and saves nothing. **Edit** changes
the saved server; leave the password or passphrase empty to keep the saved one.

**Plain FTP is unencrypted**: the form warns that your login and your backups (which can hold project
secrets) travel in the clear and can be read by anyone on the network path. Prefer SFTP or FTPS.

**Trust on first use**: the first time you connect to an SFTP server, OmpDeck shows **Trust this server?**
with the host key's `SHA256:` fingerprint (the format of `ssh-keygen -l`); compare it with your server's
and click **Trust**. For FTPS, OmpDeck first checks the certificate against public root certificates and
asks only when that fails (a self-signed or private-CA certificate); the prompt then shows the
certificate's SHA-256 fingerprint (the format of `openssl x509 -fingerprint -sha256`). Once trusted, the
key or certificate is pinned: a pinned FTPS certificate must match exactly (its name and expiry are not
checked, so a renewed certificate must be trusted again), and a server whose key or certificate has changed is
refused as a possible man-in-the-middle. If the change is legitimate, **Remove server** and add it again.

**Layout on the server**: every backup is a `<name>.tar.gz` (the same
`omp-backup-…`/`omp-project-…` names as on Drive) plus a small `<name>.tar.gz.json` sidecar with its
date, size and details. Files are uploaded as `.part` and renamed, the sidecar last, so an interrupted
upload never shows up as a backup. Only app-named backups that have a sidecar are listed, pruned or deleted;
other files in the folder are left alone. The retention is the same as on Drive: the newest 30 config
backups, and the newest 3 per project and machine. **Manage backups…** and **Manage cloud backups…**
delete older or other machines' backups.

**Remove server** forgets the server on this computer: it deletes `backup-server.json` and
`project-sync-server.json` (see [Configuration and data](#configuration-and-data)). Nothing is deleted on
the server, so the backups stay there until you remove them (or add the server again).

The server password and key passphrase are stored in `backup-server.json` in the config folder (mode
0600; on Windows the per-user `%APPDATA%` folder), never anywhere else. See the [privacy policy](PRIVACY.md).

</details>

## Project sync

Back up project `.omp` folders, sessions and learned memory independently of global configuration backups.
Restore into a chosen folder with session selection, original timestamps and explicit conflict choices.

<details><summary>Project selection, automatic backups, restore and deletion</summary>

Settings → **Sync** is a separate workflow from the config backup above and uses the same backup
destination (Google Drive or your server; see [Server backup](#server-backup-ftp-ftps-sftp)). Each row
of the **Projects** table is a folder (**Add folder…**, **Change…**) with three
switches, each showing how much it would upload. A newly added folder starts with all switches off and
nothing is uploaded until you pick what to keep and click **Back up now**:

- **.omp folder**: the project's `<folder>/.omp` (project `AGENTS.md`, rules, skills, commands, agents,
  `config.yml`, `mcp.json`, plans, …). `node_modules/`, `.git/`, symlinks and special files are skipped
  (and listed). A project `.omp` can hold secrets; it is stored only at your backup destination (your private Drive app folder or your server).
  Not offered for your home folder, whose `.omp` is omp's global directory.
- **Sessions**: every omp session whose project is this folder, with its attachments, subagent
  transcripts and referenced images. Sessions that are being written are saved up to their last complete
  line. **Choose…** opens the session list: untick the sessions to leave out. Sessions created later are
  backed up automatically.
- **Memory**: omp's learned project memory (the "sharpshooter" decisions: `architecture.md`, `product.md`,
  `style.md`), which omp keeps in its own folder (`~/.omp/agent/memories/sharpshooter/<project>-<hash>/`),
  not in the project. Offered once omp has written memory for the folder.

**Back up now** uploads one row at once. **Back up listed projects automatically** (Off, every 10 or 30
minutes, every hour, every 6 hours (default), every day) uploads only rows whose files or session choices
changed since their last backup. Each backup is one
`omp-project-<UTC time>-<host>-<folder>.tar.gz`; the newest 3 per project and machine are kept, on Google
Drive and on a server alike. Backups count toward your Drive storage or your server's disk space. Right-click
a project (or a session, under **Backup**) in the sidebar → **Back up to <destination>…** (for example
**Back up to Google Drive…** or **Back up to sftp://host…**) for a one-off backup, optionally adding the
folder to the table.

While any backup, restore or backup delete runs (started here, from the phone, or by a schedule), a pill in the
title bar shows its folder, a progress bar and the percentage. Hover it for the details (what, destination,
stage, amount, folder N of M for automatic passes, who started it, elapsed time) and **Cancel job**; click it to
open the matching Settings page. The command palette has **Backup: Cancel running job** too. A cancelled backup
uploads nothing and is not recorded as a failure.

**Restore…** (on the Sync page, or **Restore from <destination>…** in the sidebar menu, which restores
into that project's folder) lists project backups by project and machine, newest first, with older
versions selectable. Pick the folder to restore into (it is created if missing) and **.omp folder**,
**Sessions** and/or **Memory**. OmpDeck downloads and verifies the backup, then shows what will change before writing:

- **.omp**: files from the backup are written into `<folder>/.omp`. If the folder already has a `.omp`,
  you are warned which files will be overwritten; on Restore they are replaced (the old versions are
  copied to `~/.local/share/omp-deck/restore-safety/project-<time>/`, last 5 kept). Files the backup lacks
  are kept. OmpDeck never writes through symlinks; such files are skipped and listed.
- **Memory**: the files are written into omp's memory folder for the folder you restore into (the name is
  derived from that folder's path, so memory follows the project to a new location or machine). If omp
  already has memory for that folder, you are warned which files will be overwritten; the old versions are
  copied to the same restore-safety folder first. omp's pending, not-yet-merged notes are not backed up.
  OmpDeck waits for omp to finish merging memory for that folder; if omp is still busy after 10 s the
  memory is left untouched and the summary says so.
- **Sessions**: each session is added through `omp session unpack --cwd <folder>`, so omp moves it to the
  new folder and tells the agent where it now lives. **Choose…** next to the session count opens the backup's
  session list: untick the sessions to leave out (they are neither written nor listed as conflicts).
  Restored sessions keep the last-activity time they had
  when backed up, so the sidebar's newest/oldest order survives. When a session already exists on this machine,
  the dialog lists it with both ages and lets you pick, per session or for all: **Keep current** (the default;
  the backup's copy is skipped), **Overwrite** (the local copy is stopped if running, saved as an
  `omp session pack` archive under `restore-safety/project-<time>/sessions/`, removed through omp and replaced by
  the backup; if that fails the local copy is put back) or **Keep both** (the backup is added as a copy with a
  new id). Restoring sessions needs omp installed.

**Delete backups**: **Manage cloud backups…** lists every project backup by project, machine and version;
tick the ones to remove and **Delete permanently…**. The restore dialog also has a delete button per
version. Deleted backups are removed from the destination at once (Google Drive: they do not go to the
Drive trash; server: the files are deleted) and cannot be recovered.

</details>

## Worktree sessions

Give parallel agents separate git worktrees while keeping their sessions grouped under the repository.
Finish and clean up merged work, or park a clean, pushed worktree while its PR is still open.

<details><summary>Creating, moving, finishing and parking worktree sessions</summary>

Right-click a project (or use the button next to its **+**) → **New session in worktree…**: name a branch
(prefilled `wt/<date>-<time>`), pick the branch or commit to start from, and a folder (default: omp's
worktree folder, `~/.omp/wt/<branch>-<repo>`; `OMP_WORKTREE_DIR` or omp's `worktree.base` setting move it).
OmpDeck creates it through `omp worktree add` and opens a tab running omp there. New worktrees are clean
checkouts: gitignored files such as `.env`, `target/` or `node_modules/` are not copied, so the first build
in a worktree starts from scratch.

**Move to new worktree…** on a running session types omp's `/wt <branch>` once omp is idle: the session,
with its uncommitted changes, moves into a new worktree and the tab follows it.

Worktree sessions belong to their repository: they are listed among the repository's own sessions with a
branch badge (also those created by omp's own `/wt` and PR checkouts), and the status bar's git chip shows
which repository a worktree belongs to. omp itself works inside the worktree folder while the session runs.

**Finish worktree** (in the menu of any session of that worktree, or its hover button) asks that worktree's omp
session to commit its work and merge the branch into the branch it started from. The agent follows the
project's own rules (`AGENTS.md` and the like): if they don't allow committing or merging on its own, it asks
you in the chat first. Once the branch is merged and nothing uncommitted is left, OmpDeck moves the worktree's
sessions into the repository's folder with omp's `/move` (open tabs keep running there), removes the worktree
and deletes the merged branch, so nothing is left behind. **Remove worktree…** does the same on demand.
"Merged" covers regular merges, fast-forwards, squash merges and rebase merges alike: the branch counts as
merged when merging it again would change nothing, in the base branch or in its upstream (OmpDeck fetches it
first, so a PR merged on GitHub counts without pulling). Both refuse when work would be lost (uncommitted
changes, commits not in the base branch); OmpDeck never force-removes a worktree or force-deletes a branch.
Sessions left over from a worktree removed earlier are moved into the repository's folder automatically.

**Parking a worktree whose PR is still open**: Remove worktree… on a clean worktree whose commits are all
pushed but not merged yet parks it: its sessions move into the repository's folder and the worktree folder is
removed, but the local branch is kept (OmpDeck never deletes a parked branch; delete it yourself when you no
longer need it). Parked sessions carry a "parked" badge and offer **Continue in worktree** (a new worktree on
that branch, the sessions move back into it) and **Continue in main checkout** (switches the main checkout to
the branch after showing which other running sessions there will see it; refused while the main checkout has
uncommitted changes), plus **Switch main checkout back to …**. Unpushed work is never parked.

</details>

## Mobile companion

The phone companion is available as a browser app (PWA) and a bundled **Android APK**. Both use the same screens
and talk to your desktop through a **relay you host yourself**; see the [phone screenshots above](#phone-companion).
The relay only forwards end-to-end encrypted frames (Noise); it never sees your sessions, keys or content,
and there is no public relay.

New installs use **Vector**. In **Settings → Appearance**, pick a theme such as **Vector AMOLED**,
or choose **System** to switch between Vector Light and your preferred dark theme. Scale, fonts,
density and motion preferences stay on this phone.
**Conversation** controls reading, tool cards and the composer. **Terminal** controls sizing, colors,
keys and input; Control mode still needs an explicit selection. **Navigation** sets the start screen,
session and agent views, and optional last-chat and project-group memory per desktop. Links and
reloads take precedence over startup preferences.
Use the search button in **Settings** to find a section. Tap the desktop count to switch or pair
desktops, or the connection status to inspect the gateway. **Usage** shows remaining limits and
activity. **Updates** includes the Android app's own update controls when using the APK.
On a compatible desktop, **Agent capabilities** controls agent tools and automatic repository
checkpoints for new or restarted sessions. **Memory management** shows the desktop's current
limits and lets you choose a profile or customize idle timers. **Updates** has independent
automatic checks for omp and OmpDeck. Change the two backup schedules in **Settings backup**
and **Project sync**. These edits affect the connected desktop and require **Manage** permission.
**Attachment storage** sets the desktop's per-phone upload quota (1–100 GiB). **Settings backup**
can switch future backups between Google Drive and the server saved on the desktop. Existing
backups stay put. Both backup screens show running jobs and let you stop cancellable ones.
These changes also require **Manage**. Tap the connection status to inspect the gateway and ping it.
In **Notifications**, **Quiet while I am at the computer** (on) holds pushes back while you use the desktop and sends
them once you step away, unless you saw them there. **Show questions and answer them** (off) puts the question
itself, such as the command to run, into the notification with **Allow** and **Deny**, or up to three answers.
Allow appears only when the whole command is shown. On Android it asks you to unlock the phone first; a browser cannot,
and iOS shows no buttons. Control agent messages and their lock-screen titles separately. **Send test
from desktop** uses this phone's push subscription, not a local preview. On Android press Home
within ten seconds so the foreground app doesn't suppress the test.
In **Sessions**, swipe the running card left or right to change sessions, then tap to open one.
**Sessions**, **Agents** and conversation tabs start with working and waiting sessions ordered by
turn start, then idle sessions by last activity. Updates don't shuffle sessions within either group.
A new turn moves to the front; a finished turn moves to the start of the idle group.
The same order applies to live project groups, Quick switch and the default Session Manager list.
Tabs show a spinner while working, an exclamation mark when input is needed and a green light when idle.
Tap the model and effort button on the right below the tabs to switch models. For long drafts,
the message scrolls independently so the send button stays above the keyboard.
With an updated desktop, **Recents** and **Projects** search the full saved session list,
including older projects. Bookmarks lead each project in the default order.
**Projects**, **Recents** and **Bookmarks** remember your last view. **Attention** appears only while
a session needs your input. Use the header’s search button to filter, or **⋯** for bulk selection,
the session manager and running processes.

Tap **Find** in the bottom bar, the title of a conversation or the search icon on a detail page.
Search sessions, projects, subagents, settings and actions on the active desktop. Choose a project
to browse its sessions, changes and worktrees. In a conversation, commands like **Compact context**
open their usual controls. With a keyboard, use **Ctrl+Shift+K** for commands or **Ctrl+Shift+E**
for sessions (⌘ instead of Ctrl on Mac). **Settings → Navigation** can open Find as a left drawer
or turn off recent destinations. Only destination IDs are remembered, separately for each desktop.

Open **Session actions → Checkpoints** to preview changed files and line counts. Restoring
requires Manage and an idle live session. It preserves the Git index, ignored files and chat;
review the safety checkpoint to undo a rollback. If files changed since preview, review again.
**Worktrees → Switch branch** selects a local branch in a clean desktop checkout.
**Usage → Accounts** shows saved credentials and OAuth routing. With Manage, prefer an account
globally or per project, adjust global order and quota thresholds, or sign out. Project preferences
write account identifiers to `.omp/config.yml`. Sign in on the desktop.

In **Agents → Orchestration**, follow parent and child sessions, fan-out dependencies, watches,
progress and results. **Risks** separates likely merge conflicts from files that several sessions touched.
Open a child's chat or review its changes without starting a merge.

**Agents → Task agents** (also in **Settings**) shows personal and built-in definitions. Select
a project to include its agents. With **Manage**, choose a primary model and ordered fallbacks,
set effort, enable or disable an agent across projects, or customize a built-in as an editable
copy. Custom files support prompt edits and confirmed deletion. Both screens require a desktop
that supports them.

The model picker lists model roles, your favorites and every provider on the desktop with its
number of models. Tap one to open it, or search all of them. To use a pattern or a model that is
not listed, type it and choose **Use “…”**. **Effort** offers only the levels the model has. Edits
in progress survive a dropped connection, and the editor says when the agent changed on the desktop
in the meantime.

In **Inbox**, **Priority** puts questions and approvals first. Open **Inbox options** for
**Newest first**, **By project**, a project filter or refresh. The view is remembered on this
phone. Search titles, messages and projects, or tap **Agents** to see agent messages.
Tap an entry to open the conversation, hold it for actions, or pull down to refresh.
Swiping left dismisses the notification on the desktop too. **Clear all** includes filtered-out
notifications but keeps **Requests**, where you can review outcomes and resend requests that
never reached the desktop. The bell opens notification settings.

When several sessions are open, swipe the tab strip above the conversation and tap a title to switch.
Your text draft stays with its session. Send or remove attached files before switching.

The Android app and offline web app include the desktop’s Nerd Font symbols for session
titles and tabs. No system font installation is needed.

Both phone apps render omp’s Markdown cards, callouts, tabs, columns, steps, stats, trees
and details. Tap a tab to switch panels or a card or details heading to fold it.
Columns stack when space is tight.
In **Orchestration** and **Task agents**, use **Preview** / **Raw** to switch between
formatted reports, results or system prompts and their source. **Copy** keeps the Markdown.
Agent activity formats the agent’s description, not the underlying command or file path.

In **Agents**, swipe between sessions or choose **All sessions** to see grouped subagents.
Filter by status or search by task, name or role. Tap a subagent to inspect its activity and cost,
open its transcript, send a message, stop it with confirmation or revive a parked agent.
The session card’s **⋯** menu shows the latest reply, token usage and session controls.

Task cards show each subagent’s model and thinking level beside its name when available, even
while the card is folded. The same labels appear on agent messages and in subagent transcripts.

HTML and SVG drawings open as static previews, with or without `html`, `htm` or `svg` fences.
Tap **Source** or **Copy** for the markup.
Tap a drawing to enlarge it, pinch to zoom and drag to pan. **Fit** resets the view. Previews support a
subset of layout and styling; they never run scripts or fetch external resources. Unsupported blocks show source.

Tap an image to enlarge it, then pinch or double tap to zoom and drag to pan, as with drawings. **Actual size** shows it
pixel for pixel. Tap beside the image to close it. Markdown images and `<img>` tags can appear in the middle
of a sentence or share a line. For PNG, JPEG, GIF or WebP files inside the session's project,
the desktop sends the current file through the encrypted connection. Relative paths and absolute
paths inside the project work. For a local image outside the project, desktop chat and the phone
show a warning with the path instead. Choose **Show image** to load just that image. On the phone
this requires **Control** permission. The file must still exist. Hidden files, linked files and
web URLs are not fetched. Update both OmpDeck and the phone app to see these previews.

Verified end to end on a real Android phone (Chrome): pairing, prompts, attachments, push notifications through
Google's push service, and reconnects.

1. Run the relay on a server your phone can reach over HTTPS. The release's `omp-deck-relay-<version>-x86_64-linux`
   archive holds the binary, the phone app (`web/`) and a systemd unit. Setup, TLS, containers and room
   enrollment are in [docs/relay.md](docs/relay.md).
2. Open **Tools → Mobile access → Gateway**. Turn on mobile access and choose **While open** or **Always on**.
   With Always on the phone also works while OmpDeck's window is closed, and it survives logins and crashes.
3. In **Devices**, set the relay URL and the room key from `omp-deck-relay enroll`. Choose **Pair device**
   to show a QR code. Scan it with the phone, check that both screens show the same
   fingerprint, and approve the device with the permissions it gets: **View** (read only), **Control** (prompts,
   steering, terminal input, starting sessions) and **Manage** (deleting, settings, backups, updates).
   Paired devices are listed in the same card, with their notification state, and can be revoked there.
   Clicking elsewhere in OmpDeck (or Esc) only hides the pairing dialog: a **Pairing** pill in the title bar brings
   it back until the pairing ends. Only **Cancel** / **Deny** end it.

**Android APK:** install the signed `OmpDeck-<version>.apk` from
[GitHub Releases](https://github.com/lavinhoque33/omp-deck/releases/latest) (Android 8+; Google Play Services
for native notifications). The UI ships in the APK, so UI updates require an APK update. Paste the desktop's pairing
link into the app; browser pairings stay separate. Native notifications use your Firebase project and encrypted FCM
data messages. Configure Firebase once on the desktop; newly paired phones receive the public client settings
automatically when you turn on notifications, with no JSON file to copy to each phone. It checks for APK updates
in-app and downloads verified upgrades on request; Android confirms the installation.
Build, signing and Firebase setup: [docs/android.md](docs/android.md).

**Browser/PWA:** add the app to the home screen: tap **Install** on its banner where offered (Chrome, Edge,
Opera, Samsung Internet), otherwise follow the browser-menu hint. Pair and install from the same browser.
**While sessions work** in the app's notification settings (off by default) keeps one silent notification per desktop: how
many sessions work or wait for you, with a running clock. See [docs/android.md](docs/android.md).

Browser Web Push needs an HTTPS relay. Both clients skip notifications for the desktop currently visible and
connected on the phone; other paired desktops retain their own notification preferences.
Google Drive sign-in and other desktop-only steps are handed to the desktop ("Sign in on the desktop").

## Uninstall

- Installed with `install.sh`: `curl -fsSL https://raw.githubusercontent.com/lavinhoque33/omp-deck/main/packaging/install.sh | sh -s -- --uninstall`
  (or `./install.sh --uninstall` from the extracted tarball).
- `.deb`: `sudo apt remove omp-deck`; `.rpm`: `sudo dnf remove omp-deck`; AppImage: delete the file.
- Windows: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/lavinhoque33/omp-deck/main/packaging/install.ps1))) -Uninstall`
  (removes the program and its Start menu entry; omp stays).
- Settings and data stay in the directories above; delete them for a full clean-up. Running omp sessions keep
  running: stop them from the sidebar, with `tmux -L omp-deck kill-server` (tmux backend) or
  `omp-deck-host kill <name>` (host backend; `omp-deck-host ls` lists them).

## Development

The Rust workspace includes the native desktop, persistent session host, shared service, gateway and relay.
The phone UI lives in `pwa/`; `android/` bundles it in the native Android shell.

If you used the separate 0.37.1 portable preview, switch to the standard package.

To build the default desktop from source, build all three binaries together, then run the desktop:
```sh
cargo build --manifest-path crates/omp-deck-gpui/Cargo.toml
crates/omp-deck-gpui/target/debug/omp-deck
```
This is a live gateway client, not a read-only viewer. Opening a session can start omp.
GPUI draws the chat, terminal, split panes, settings and management screens directly. Use **Tools** or Ctrl+Shift+K
for commands and the gear for preferences and full settings. Tabs follow their projects; selecting
a project lets you browse without switching tabs. The active tab names its project. An amber bell
marks a finished turn and a coral alert means the session needs your input. Use **+** on the rail
to start in another folder without changing the filter. Hover over the project rail for names, session totals,
bookmarks and running counts. Hover a project for **New session**, the other session view, or
**New session in worktree**. The **…** menu keeps the project list expanded while you choose.
Star projects to keep them first. Click the project header
to search or hide the rail. Filter sessions by title, folder, branch or ID across the current scope.
Opening a tab outside that scope leaves the folder filter in place. Running shows detached sessions
and their parking status. Closing a tab detaches it.
Drag tabs to reorder them, or drop a tab on a split pane to move it there. Dropping on another
visible session swaps their panes. Ctrl+Alt+Arrow moves pane focus. Drop files on a conversation
to insert quoted paths into its draft, or on the composer to attach the files.
Local drafts and attachment paths are saved per session on this device. Reopening a tab restores
the draft without sending it. If omp already has text or attachments, its editor takes priority.
The pencil on an attached picture opens it for editing: draw, point with an arrow, frame, write, cover a part or crop before you
send it. **Redact** replaces the pixels under it in the file that is sent, so nothing of them is left. The picture you
attached is not changed.
Use Ctrl+Shift+Enter to insert a local draft into omp without submitting it. Backspace in an empty
composer cancels a pending model-switch compaction.

Ctrl+, opens preferences. In **Appearance**, choose Carbon or Ultraviolet for a true-black canvas,
Blueprint for cool blue, Copper for warm dark colors, or Porcelain for light. New GPUI profiles
start in Carbon. Existing styles are shown as their closest match; selecting a theme also updates
the shared desktop preference. Ctrl+PageUp/PageDown switches sections while preferences are open.
In **Appearance → Fonts and scale**, switch between **UI font** and **Chat output**.
The latter changes Bash, Grep, Eval, diffs and code blocks
without changing the terminal. Keep JetBrains Mono (the default) for aligned columns, pick another
face, or select **Match UI font** to follow the interface.
Alt+P opens **Model Explorer**. Tab switches between model and provider search. Browse with the
arrow keys or Page Up/Down, Enter selects, Ctrl+D toggles a favorite and Ctrl+T switches between
the current session and task agents. Select a model to switch, or use the numbered Ctrl shortcuts
shown on hover to change the current model’s effort. Prices and capabilities come from omp.

Chat and the composer share a centered reading column. Use the double chevron in the composer to
expand it for longer drafts. **Details** toggles the session inspector; on smaller screens it starts
closed to leave more room for chat. Running agents expand in Details and collapse when they finish.
Its agent list counts who is working, waiting for other agents and failed, and can be searched and filtered.
An unfolded agent thread separates its recent tool calls and output from the assignment. **Fold**
hides the live stream without stopping the agent.
Hover the lightning bolt to the right of the composer for a vertical shortcut bar. Compact, Shake
and More open a horizontal row to the left. Use ↑/↓ on the bar and ←/→ in the row, or open **Details**
for the same actions with labels. Right-click the conversation or composer for selection and editing
commands. Up on the first line recalls recent prompts from the current omp profile. Down on the last
line moves forward to your draft. Drag past the conversation edge to select across screens.
Folded Bash cards keep a compact preview. Expand the card for the full command and output.
Compact Eval cards show the first lines of source and the last lines of output. Click **more lines**
or **earlier lines** to expand just that block. Each cell keeps prints, tables, Markdown and JSON
together in order. Small JSON values appear inline; click an array or object summary to unfold it.
Hover the Eval header for **Copy output**, including folded values and hidden lines but not source.
Use **Split** or **Unified** on an edit preview to compare changes side by side or in one column.
Split wraps long lines and keeps old and new rows aligned. Live thinking shows its latest lines;
expand it to see earlier reasoning.
Click an agent's job tile to read its **Agents → Transcript** without unfolding the original
Task card or leaving your place in chat. **Details → Agents** lists running agents first,
keeping their existing order.

**↑ Answer** and **Answer ↓** above the conversation go from answer to answer (Ctrl+Shift+Up/Down).
In omp's plan review, select a passage to comment on it. Comments stand under the text they are about and can be edited or
removed. omp gets them when you press **Refine**.
**Copy link** in Session details or a session's menu copies an `omp-deck://session/…` link for your notes. Opening it on this
computer shows that session, and starts OmpDeck if needed. It holds only the session's ID and works on no other computer.
OmpDeck registers itself for these links, for your user only, when you copy the first one.

Chat and agent transcripts render omp’s Markdown cards, callouts, tabs, columns, steps,
stats, trees and details. Switch tabs or fold a card locally. Find opens the matching tab
and any enclosing folds. Idle summaries appear separately as **Recap while you were away**.
SVG and HTML drawings open as static previews, with or without code fences. Local SVG masks
are supported, including the ones used for heatmap labels. Choose **Source** to read the markup,
**Preview** to return to the drawing, or **Copy** to copy the code. HTML supports a subset of
layout and styling, not a browser: previews never run scripts or fetch external resources.
Click a drawing or chat image to fit it to the window. Scroll or pinch over a detail to zoom,
or use **−** and **+**. Drag or use the arrow keys to pan. **Actual size** (`1`) shows one
image pixel per display pixel. **Fit** (`0`) follows window resizes. Click without dragging
or press Escape to close.

The Agents heading in Details folds the list. **Agents** on the session bar opens
the dashboard with the current session expanded first. Choose **Orchestration** to follow child
sessions, dependencies and worktree risks. The agent reader opens in the tab area. Move between
agents or follow a parent or child without losing your choice of Transcript, Output or Task.
The agent transcript opens in **Reading** mode: short tool blocks open, long ones show a
three-line preview, and thinking stays folded. Click a heading to toggle one block, or
choose **Expand all** or **Collapse all** for the whole transcript and incoming entries.
Each tool card pairs the call with its output, even when parallel tools finish out of order.
Copy a command separately from its options, or switch to **Raw** for the recorded arguments.
Use **Open in chat** to return to the live conversation. If chat is unavailable, use the
interactive terminal or choose **History** to read the saved conversation.

Drag the right edge of Projects to resize it, or double-click the divider to reset. Hover a tab
for session details and bookmark controls. **Needs You** (Ctrl+Shift+I) keeps pending decisions
together, the longest waiting first; Ctrl+Shift+N goes from one waiting session to the next and leaves drafts alone.
The bell opens **Activity** for notifications, pairing requests and backup progress.
In the agent reader, use Ctrl+A and Ctrl+C to
select and copy across the document. Open **Mobile access** from the command palette to manage
paired devices. Compare the phone fingerprint with the one on the phone before approving access.

**Mobile access → Attachment storage** shows uploads by phone. Each paired device starts with
a 5 GiB allowance across all sessions. Set the per-device limit from 1 to 100 GiB, or select files
to delete after reviewing their sizes. Deleting a file can break references in older chats. Lowering
the limit does not delete files immediately. When a new upload needs space, only uploads at least
30 days old are eligible for automatic removal. Individual files are limited to 20 MiB.

When content doesn’t fit, drag the scrollbar or click its track to jump. In **Backup & sync**,
the page tabs stay visible while you scroll through server settings or project folders.

The command center (Ctrl+Shift+K) and quick switcher (Ctrl+Shift+E) show a preview of the
highlighted result. F1 folds the preview. In **Agents** or an expanded inspector card, use
**Open in chat** to work with an agent, or **Read transcript**, **Output** or **Task** to
inspect its work. The session tree (Ctrl+Shift+B) has a resizable reading pane. **Changes**
(Ctrl+Shift+G) opens beside the conversation so you can keep typing. Drag its edge to resize it
or expand it for a full-width review. Right-click a file or press Shift+F10 for file actions.
Search for a file, choose unified or side-by-side review, drag across code to
copy it, or use line numbers to comment. **Checkpoints** previews what a rollback would change.
Click the **omp** version badge in the title bar to run the update in a new tab, or the
**OmpDeck** version badge to update and restart the desktop. If both have updates, both badges appear.
Use **Tools → Software updates** to check or install updates for omp and OmpDeck separately.
Open **Settings → Updates → Software updates** to compare versions or track a download,
or open **Health** for diagnostics.

Click a context, token, cost or progress chip to pin **Session insights** beside the conversation.
The panel follows the focused session. Model totals reflect recorded spend across branches;
missing prices are not estimates. Use Ctrl+F to search the conversation or an agent’s transcript
or output. Search navigation changes the reading position, not the conversation branch.
Ctrl+Shift+S opens the **Session Library**. Choose cards or a table and adjust its columns on
this device. Ctrl+, opens **Configuration Studio** to find preferences, omp settings and agent
definitions. Check the scope before changing a setting.

**Usage → Accounts** groups saved credentials and externally configured accounts by provider.
Choose global or project routing before saving changes. A preference is not a session pin.
**Add account** opens a separate sign-in window within the app; you can copy a device code
or paste an authorization response without replacing another pending answer.

<details><summary>Build commands, architecture, mobile protocol and release checks</summary>

```sh
cargo build --workspace
cargo test --workspace            # Linux tests use throwaway tmux sockets and host namespaces
cargo clippy --workspace --all-targets -- -D warnings
# Windows compile check from Linux (cargo install cargo-xwin; rustup target add x86_64-pc-windows-msvc):
cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```

The workspace separates native presentation (`omp-deck`), terminal rendering/encoding (`deck-term`),
PTY/ConPTY persistence (`deck-host`), OS/session/project operations (`deck-core`), and executable
application policy (`deck-service`). The desktop uses the shared service for composer-safe commands,
model tracking, input ownership, transactional settings and notification policy. Headless owners use
wake callbacks independent of the desktop event loop; host observers can follow output without taking control.

The [mobile companion contract](docs/notes/mobile-companion.md) records command parity and remaining
slices. The shared service, per-user **gateway** (`omp-deck-gateway`), relay, pairing, device protocol
and PWA are built and shipped. The desktop is a
private-local-IPC client of the gateway, which owns sessions, jobs, watchers, settings and notifications and
is started on demand (singleton per user/namespace). **Mobile access → Gateway** chooses the lifetime:
Off (default; the gateway still serves the desktop and exits after the last window and accepted work),
While OmpDeck is open, or Always on (user systemd unit on Linux, logon scheduled task on Windows;
enabling picks Always on). Installers and self-update drain the gateway before replacing binaries and
resume it afterwards; uninstall removes only OmpDeck's registration. deb/rpm removal has no maintainer
script: a running supervisor notices its missing program after ~30 s, removes its own registration and exits.
On Linux the gateway is verified end to end with real omp (`cargo test -p
deck-service --test gateway_e2e`, systemd Background run, Xvfb GUI smoke). On Windows, CI runs the workspace tests,
real-omp live control, the ConPTY host smoke and a GUI typing/screenshot check through the gateway; the Always on
registration, `install.ps1` drain/resume and gateway toasts are not covered by CI.

The daily **omp canary** runs against the latest real omp, separately from pinned CI. A sandboxed
scripted model drives native chat screens. New interactive controls fail the check; cosmetic drift
is reported separately for review.

The shipped phone transport ([slice 3 design](docs/notes/mobile-relay.md)): `deck-remote` holds the relay
wire format and the Noise device protocol (pairing `IKpsk1`, reconnect `IK`), with a TypeScript port for the
PWA in `pwa/` (`bun test` checks it against shared vectors). `omp-deck-relay` (`crates/deck-relay`) is the
self-hosted relay; see [docs/relay.md](docs/relay.md). The gateway links to a configured relay, and Settings →
General → Mobile access pairs phones (QR + fingerprint approval), lists, renames and revokes them. Paired phones
speak a typed device protocol (`deck_remote::api`: sessions, live control, prompts and actions, transcripts, changes,
terminal view/input, permission-checked per request; flow-controlled, outcomes recoverable after a reconnect),
verified end to end with real omp and the GUI closed (`cargo test -p deck-service --test remote_device`).
The PWA's browser and live-device gates run from `pwa/`: `bun run e2e`, `bun run live` and `bun run phone`.

Packaging scripts live in `packaging/`: `build-tarball.sh`, `appimage/build-appimage.sh`, `install.sh`,
`install.ps1`, `windows/fetch-conpty.ps1`. CI runs on Linux and Windows; releases are built by GitHub Actions
when a `v*` tag is pushed (the tag must match the version in `Cargo.toml`).

</details>

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

<details><summary>Bundled third-party assets and their licenses</summary>

Bundled third-party assets: the UI fonts [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono),
[Inter](https://github.com/rsms/inter), [Geist and Geist Mono](https://github.com/vercel/geist-font),
[IBM Plex Sans](https://github.com/IBM/plex), [Manrope](https://github.com/googlefonts/manrope),
[Space Grotesk](https://github.com/floriankarsten/space-grotesk),
[Plus Jakarta Sans](https://github.com/tokotype/PlusJakartaSans), [Onest](https://github.com/googlefonts/onest),
[Outfit](https://github.com/Outfitio/Outfit-Fonts), [Sora](https://github.com/sora-xor/sora-font),
[Bricolage Grotesque](https://github.com/ateliertriay/bricolage), [Lexend](https://github.com/googlefonts/lexend),
[Figtree](https://github.com/erikdkennedy/figtree), [Urbanist](https://github.com/coreyhu/Urbanist),
[Red Hat Mono](https://github.com/RedHatOfficial/RedHatFont), [Martian Mono](https://github.com/evilmartians/mono)
and [Victor Mono](https://github.com/rubjo/victor-mono-font) (SIL Open Font License 1.1, all license texts in
`crates/omp-deck/assets/fonts/UI-FONTS-OFL.txt`), [lucide](https://lucide.dev) icons (ISC,
`crates/omp-deck/assets/fonts/lucide-LICENSE.txt`) and [Symbols Nerd Font Mono](https://github.com/ryanoasis/nerd-fonts)
(adapted as OmpDeck Symbols) for session icons (`crates/omp-deck/assets/fonts/NerdFonts-LICENSE.txt`).
Linux builds draw emoji with [Twemoji](https://github.com/twitter/twemoji) (from
[Twemoji Mozilla](https://github.com/mozilla/twemoji-colr), adapted as OmpDeck Emoji, CC-BY 4.0,
`crates/omp-deck/assets/fonts/Twemoji-LICENSE.txt`).
The Windows build ships Microsoft's ConPTY
(`conpty.dll`, `OpenConsole.exe` from the `Microsoft.Windows.Console.ConPTY` package, MIT).

</details>
