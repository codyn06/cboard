---
status: accepted
---
# What cboard does on phones and tablets

The desktop app is cboard's only client, and nothing described here is built yet. The owner decided
the mobile scope on 2026-12-29 (#468, #407, #482, #485).

## Devices

iPhone and iPad come first and are designed for together. Android comes later.

| Device | Canvas |
|---|---|
| Phone | Look, with light edits |
| Tablet and desktop | Full editing |

A phone has full notebooks and documents, and a read-only graph.

**Light edits** are: select, move, edit text, change colour and delete. A phone cannot draw, resize
or add new layers on a canvas. Those stay on tablet and desktop. The graph is read-only for people on
every device.

## Data and agents

- Each device keeps its own copy of a project and syncs through a relay. There is no shared database.
- A phone does not host MCP for agents, because iOS limits work in the background. Agents on the
  desktop read synced notes over MCP.
- On a phone or tablet, the app stops its server when it goes to the background and starts it again
  when it returns. It still talks to the server over the local port. The desktop app does not change.
- When joining a project, people choose everything or notes only, on computers too. Phones suggest
  notes only.

## User interface

**The UI toolkit is open.** It is GPUI or a separate mobile interface. The device test in #467 will
answer this, and this ADR does not decide it.

If pinch and Apple Pencil support do not reach GPUI in time, cboard keeps its own small patched copy.

## Constraint

A free Apple account allows 3 apps per device, and its profiles expire after 7 days (#407).

## Not chosen

- **Android at the same time.** iPhone and iPad come first; Android comes later.
- **Full canvas editing on a phone.** A phone is for looking at a canvas, with light edits. Full
  editing stays on tablet and desktop.
- **A server shared by devices.** Each device keeps its own copy and syncs through a relay instead.
- **Calling the server directly, without a socket.** It would save work on each request but change
  more code.
