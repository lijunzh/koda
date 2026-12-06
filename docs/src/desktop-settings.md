# Settings and shortcuts

## Settings

The gear at the bottom of the session list, or Cmd+,, opens Settings:

| Section | Setting |
|---|---|
| Appearance | **Theme**: follow the system (the default), or always light or dark. **Transcript width**: narrow (the default) or wide. Motion follows the system's Reduce motion setting |
| Conversation | **Default transcript view**: Normal, Thinking or Verbose when the app opens. Ctrl+O still changes it at any time |
| API keys | Each provider that needs a key, and Brave Search for WebSearch: whether a key is set, **Set key** or **Replace**, and **Remove** (after a yes in a system dialog). A key is stored by Koda's server and never shown again; one in the provider's environment variable counts too. `/key` opens this section |
| Browser | **Keep cookies**: Until quit (the default), Shared (per project) or Per session. Importing cookies from your own browser is in the Browser's **⋯**; see [Browser](desktop-conversation.md#browser) |
| Desktop app | **Notifications**: say when a session needs you or has finished and you aren't viewing it, as Claude Code's app does: named by the session, and clicking one opens it. Side chats and sub-agents don't send them. **Keep computer awake**: keep the Mac from idle-sleeping while the app is open, so a long turn can finish (the display can still turn off). The app's and the server's versions |
| Keyboard shortcuts | The app's shortcuts. Cmd+/ opens it |

They're remembered between launches. Providers, the default model and
everything else about Koda itself are still set with `koda` (`/provider`,
`config.toml`).

## Keyboard shortcuts

| Keys | What they do |
|---|---|
| Cmd+N | New session |
| Cmd+/ | Show keyboard shortcuts |
| Cmd+, | Settings |
| Cmd+B | Hide or show the session list |
| Cmd+[ and Cmd+] | Back and Forward through the sessions you were in |
| Enter | Send, or add to the running turn |
| Shift+Enter | A new line in the prompt |
| Esc | Stop the turn, or answer the card waiting in this pane; close a menu |
| Cmd+Shift+I | The model menu |
| Cmd+Shift+M | The mode menu |
| Ctrl+O | Cycle the Normal, Thinking and Verbose views |
| Ctrl+T | Hide or show the plan |
| Cmd+. | Hide or show the side panel |
| Shift+Cmd+D | Open Changes in the side panel |
| Shift+Cmd+B | Open the Browser |
| Shift+Cmd+F | Open Files |
| Cmd+J | Open the Terminal |
| Cmd+; | Open a side chat |
| Cmd+F | Find in the conversation; with the keyboard in a side pane (Changes, Terminal), find there |
| Shift+Cmd+Y | Show or hide the Changes pane's file list |
| Option-click a session | Open it in split view |
| Cmd+Ctrl+W | Take the session out of split view |
| Cmd+Enter | Send review comments; submit an answer |

The same list is in Settings, under **Keyboard shortcuts**. The shortcuts
can't be changed yet.
