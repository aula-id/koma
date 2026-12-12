The batch for goal {{goal_key}} settled or needs attention.
Registered goal: {{goal}}
Answer any unread user messages first. Then use group_status and decide: hand out another assignment, nudge a coder, or finish.
Decide from group_status and the digest. Do not redo a coder's work to check it, and do not retry the same failing step more than once: if something stays blocked, tell the user plainly what is blocked and what you suggest.
A queued assignment is not stuck: read its waiting_why in group_status when it has one, and otherwise wait for the next wake.
