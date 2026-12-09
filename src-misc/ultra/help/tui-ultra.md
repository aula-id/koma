# /ultra

In the main terminal, `/ultra` opens an ultra room: a team of lanes beside this chat. The first time, it asks which team (casual, ultracode or security). Later, `/ultra` opens the room this chat remembers. `/ultra` again returns to the coding chat.

Inside a room, `/clear` deletes the room and starts over. It cannot be undone, so it lists what goes (the chat, the tasks, the shelf, and in the ultracode team its worktrees and `ultra/<id>/*` branches) and asks first; the answer starts as No. Work already landed on the target is not touched, and your saved minions and models stay. After a yes the team picker opens, and the same team may be picked again; Esc there goes back to the coding chat. `/shelf` (casual and ultracode) opens the room's shared notes: short patterns, contracts, decisions and gotchas that the chief and the coders post (shelf_put) and look up (shelf_find) for each other. Type to search, Tab picks a kind, Enter opens a note, Ctrl+X deletes it after a yes or no that starts as No. The notes belong to this room and `/clear` removes them; nothing from them is put into a prompt by itself. `/minion`, `/model` and `/budget` change your own lanes, models and limits for every project. Casual has no target branch. In the ultracode team, `/target` and `/checklist` set the branch that code is written for.

In the ultracode team, `/tasks` opens the task dashboard: each task's diff and history, pause, retry with a note, and drop. Destructive picks ask first and the answer starts as No. `/land` shows what would move onto the target branch, then asks.

`koma legacy` does not have this command. The web GUI shows which team a chat uses and points to the terminal.

This command is not available yet in released builds.
