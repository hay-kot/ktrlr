# Shared state in labels

Ktrlr clients (the desktop app, the phone app, a terminal UI) share which
agents a person has seen through herdr-core terminal labels. Look at an agent
on one client and it stops being "done" on all of them. Pins are not labels:
the daemon keeps them (see the end of this file).

Labels live on the terminal, so this state ends with it. Every client
already gets them: herdr-core's `events.subscribe` snapshots carry `labels` and `turn`,
and each `labels` event carries the whole map. Remote terminals
(`mac/t7`) work the same way.

Clients that don't know these labels keep working: everything here is
optional, and a missing label falls back to what the client did before.

## `ktrlr.seen=<turn>`: the last turn a person looked at

`turn` is core's counter: it goes up each time the terminal stops working.

Showing an agent:

1. `blocked` or `error`: needs you.
2. `working`: working.
3. Otherwise (`idle`, `done`, ...): **done** when `turn > ktrlr.seen`,
   else **idle**.

With no `ktrlr.seen` label, use your own seen rules for that terminal.
A missing label is not `0`.

Writing it:

- When a person is looking at an agent, write `ktrlr.seen=<turn>`. Write
  only to raise it, and also when it's missing (so terminals started
  elsewhere join).
- "Looking" means really in front of someone: the window or app in the
  foreground and that agent drawn on screen (a peek or a floating view
  counts; a pane covered by another terminal doesn't). A screen left on in an empty room
  shouldn't clear everyone's "done".
- Write once per turn while it stays on screen, not on every update: then
  a "mark unread" from another client isn't overruled by a screen nobody
  watches. Looking again later raises it again.
- A turn ends with a `status` event first, then a `turn` event. Decide on
  the `turn` event.
- Mark unread is the one lower write: `ktrlr.seen=<turn - 1>`. At turn 0
  nothing has finished yet, so there is nothing to mark.
- A terminal a client starts gets `ktrlr.seen=0`.

Last writer wins. Turn counts observed progress: an agent that goes from
blocked to idle without working again keeps its turn.

How long a done row stays in place while you look at it is up to each
client.

## `ktrlr.agent_session`: an agent's conversation id

On a claude or pi agent terminal, the conversation id the daemon started it with, so its conversation view resumes that conversation and never another agent's in the same folder. A client reads it and never writes it.

## `ktrlr.ending_view`: an agent terminal ending for the conversation view

Before `conversation.switch` to the conversation view kills an agent terminal, the daemon puts `ktrlr.ending_view=conversation` on it. Core keeps the label on the finished record, so a client that sees the terminal end reads it with `terminal.get` and shows the agent's conversation in the same pane instead of closing it, whoever made the switch. A client reads the label and never writes it.

## `ktrlr.launch`: which start a terminal is from

The daemon puts a new id on each agent terminal and shell it starts for a session, but not on the setup terminal, and takes it off once the start is over. When core does not answer a start in time but carries it out later, the daemon knows the terminal by this id and ends it, because the start has failed for everybody by then. A client never writes it.

The id is `<home>/<daemon run>/<start>`, where the home is the machine id and a hash of the data folder's path. A terminal that still has the id of an earlier run of this daemon comes from a start that a restart cut off. The daemon keeps an agent's terminal when the session is active, the agent runs in the terminal view and it has no other terminal. It keeps a shell when the session is active. Any other terminal it ends. While a start of the agent is under way it waits, and when it cannot tell, such as with a new session store, it keeps the terminal. It leaves the ids of another home on the same core alone.

## `ktrlr.replaces`: which agent a new one takes over from

The daemon puts it on the terminal of the agent that a `session.switch` starts, and takes it off together with `ktrlr.launch` once the old agent has ended. A daemon that finds both labels after a restart ends one of the two agents: the new one when the old agent was not closed yet, the old one when it was. It ends neither without the label, or when the old agent was opened again since. A client never writes it.

## `ktrlr.role`: agent or shell

The daemon puts `ktrlr.role=agent` or `ktrlr.role=shell` on each terminal it starts for a session. A terminal with no role counts as a shell.

## Pins are not a label

Pins used to be the label `ktrlr.pinned=1`. The daemon keeps them now (`pin.add`, `pin.remove`, `pin.move` and `pin.list`, see `ktrl-protocol.md`), and on its first start it moves any old label into a pin and clears it. Pinned agents go first, in the client's usual order. The daemon also mirrors pins onto Herdr's own label (see "Herdr's labels").

In the desktop app, mods pin with `pin.add {terminal}` and `pin.remove {terminal}` and read `pinned` from `agents()`.

## Herdr's labels

The Herdr phone app reads and writes `herdr.seen` and `herdr.pinned` on herdr-core terminals. The ktrl daemon keeps them in agreement with ktrlr's state on the terminals of its own machine's core, in both directions, so the phone app and ktrlr clients show the same thing.

- `herdr.seen` holds a turn number, like `ktrlr.seen`. The daemon keeps the two equal. When one side changes, the daemon copies it to the other side, also when the new value is lower (mark unread). When both differ with no earlier pair to compare (first sight, daemon start), the higher value wins. A value that is not a number is ignored.
- `herdr.pinned=1` is on every pinned terminal and on no other. Pinning or unpinning in ktrlr sets or clears it. Setting it from the phone adds a pin at the end of the list, and clearing it removes the pin. On first sight the pin list wins, so a stale label from before does not pin a terminal again.

A client may read either seen label and gets the same answer. Terminals of other machines (`box/t7`) are the business of that machine's daemon.

The daemon never writes `herdr.space` or `herdr.tab`. Stock Herdr adopts a terminal that carries them into its own workspace and tab, and could end ktrlr's terminals with it.

## `ktrlr.keep=0`: show the terminal without keep

Ktrlr turns on core keep for each terminal it shows in a pane, so a lost terminal or one a signal ended comes back as a login shell at the same address. A tool that watches its program's exit (a service runner, a test harness) labels the terminal `ktrlr.keep=0` before Ktrlr adopts it. Ktrlr then never turns keep on for it: when the program ends, the terminal finishes, its pane closes and the daemon drops its pin. Only the value `0` opts out. Ktrlr does not turn off a keep that is on already.

## Labels external tools set

A tool that starts a terminal in a coding session's space (a service runner such as svx) labels it so the app shows it as a tab and the daemon counts it in the session:

```
hc run --label ktrlr.space=<session id> --label ktrlr.tab=<session id>:svx.<stack>.<svc> --label ktrlr.keep=0 -- <command>
```

- `ktrlr.space`: the app space the terminal shows in. A session's space id is the session id, so a terminal there belongs to that session unless `ktrlr.session` names another. A space that is not a session stored by the daemon gives no membership.
- `ktrlr.tab`: `<space>:<tab>`. The tab part names the terminal in `session.show` when `ktrlr.terminal` is not set. With neither, the name is the program's basename (argv[0]), then the address.
- `ktrlr.session`: explicit membership. It wins over `ktrlr.space`.
- `ktrlr.terminal`: the terminal's name in its session.
- `ktrlr.keep=0`: see the section above.

The daemon applies this to its own core's terminals, so a terminal on another machine joins the session through that machine's daemon. Recycling or deleting the session ends these terminals too.

## Adding more

Labels suit small values that change at human speed. Use the `ktrlr.`
prefix. Bigger or app-wide state belongs in documents (`doc.get`,
`doc.set`), and state for one device stays on that device.
