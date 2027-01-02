# Agent Office

Open **Agent Office** from **Views & insights**, the **Go** menu or the command palette. The default shortcut is **Ctrl+Shift+P** (**Cmd+Shift+P** on macOS).

![Agent Office with a team at the whiteboard and an approval waiting at the counter](agent-office.webp)

## Find a conversation

Select **Needs Input** to find agents waiting at the review counter. Hover over an agent to see its workspace, model, current request or tool and elapsed time. Click the agent to open the conversation. With the keyboard, use the arrows to browse, **Enter** to open and **Esc** to leave.

Search by agent, project or provider. Select a status twice to clear the filter. Larger groups occupy additional floors. Use the arrows beside the floor number to change floors.

| Location | What to look for |
| --- | --- |
| Engineering desks | The screen and badge show the current tool or thinking state. |
| War room | Collaborating agents gather at the whiteboard and conference table. A moving light links a parent and child. |
| Review counter | An amber mark flags an approval, question or failure. |
| Lounge | Resting agents sit with teammates who just finished. A green check marks completion. |
| Server bay | From left to right, the racks show connectivity, running agents and tool activity. The footer gives the counts. |

Choose **Zoom** and drag to look around, then **Fit** to see the whole office. On a narrow screen, tap a name in the list below the map to open its chat.

## Choose sound

The office opens muted. Click **Audio** to cycle through **SFX**, **Ambient** and **Mute**. SFX plays short event cues. Ambient adds room tone, keyboard taps and occasional coffee sounds. Muting alert sounds also silences the office. Leaving the page stops playback.

## Preview with example agents

From the repository root, run the offscreen benchmark with the office scene. It uses sample conversations and writes frames to the directory you choose.

```sh
mkdir -p office-preview
HEXU_UI_FRAMES=2 HEXU_UI_SCENES=Office HEXU_UI_BENCH_THEME_SHOTS=office-preview \
  cargo run --locked --features bench --bin hexu-ui -- --bench-render
```
