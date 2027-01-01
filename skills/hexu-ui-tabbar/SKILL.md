---
name: hexu-ui-tabbar
description: Organize open agent tabs in the hexu desktop tab bar: list tabs, create/rename/recolor/collapse/expand/dissolve groups, and move or remove tabs.
---

Run locally while hexu desktop is running:
1. `hexu-ui tabbar '{"action":"list"}'` → active workspace, open tabs, group/tab IDs (multiple instances: `--instance PID` using the reported PID).
2. Run a JSON request below with real IDs (JSON-encode variable input; 1 shell arg).
3. Verify from returned layout (same fields as `list`).

- Create group: `{"action":"create","name":"Review","color":"purple","tabs":["TAB_ID"]}`
- Update: `{"action":"update","group":"GROUP_ID","name":"Ready","color":"green","collapsed":true}`
- Add to group: `{"action":"add","group":"GROUP_ID","tabs":["TAB_ID"]}`
- Remove from groups: `{"action":"remove","tabs":["TAB_ID"]}`
- Dissolve group (keeps tabs open): `{"action":"ungroup","group":"GROUP_ID"}`

Colors: `blue`/`green`/`amber`/`purple`/`rose`/`cyan`/`orange`/`slate`. `create` needs >=1 unpinned tab (`name`/`color` optional). `update` takes any subset of `name`/`color`/`collapsed`. `add` expands target group; removing/moving last member deletes old group. `list` includes sidebar-filtered open tabs; edits apply wherever members appear.
