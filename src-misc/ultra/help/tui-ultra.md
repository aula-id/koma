# /ultra

In the main terminal, `/ultra` opens an ultra room: a team of lanes beside this chat. The first time, it asks which team (casual, ultracode or security). Later, `/ultra` opens the room this chat remembers. `/ultra` again returns to the coding chat.

Inside a room, `/preset` switches to another team. Switching deletes the current room and cannot be undone, so it asks first and the answer starts as No. `/minion`, `/model` and `/budget` change your own lanes, models and limits for every project. `/target` and `/checklist` set the branch that code is written for.

In the ultracode team, `/tasks` opens the task dashboard: each task's diff and history, pause, retry with a note, and drop. Destructive picks ask first and the answer starts as No. `/land` shows what would move onto the target branch, then asks.

`koma legacy` does not have this command. The web GUI shows which team a chat uses and points to the terminal.

This command is not available yet in released builds.
