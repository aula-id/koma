Review task {{task}}: {{title}}

Spec:
{{spec}}

Owned paths: {{owned_paths}}
Branch {{branch}}, head {{head}}. You are in the author's worktree, read-only. The frozen diff is on the shelf: get {{diff_key}}. This is review round {{round}}.

Find a reason this must not merge: correctness against the spec, edits outside the owned paths, a behaviour with no test, security, broken callers. Publish your verdict with put_review under the key {{review_key}} (expected_revision 0): verdict approve, or reject with must_fix listing each thing to fix and where. Then call group_task_complete once with outcome passed, citing {{review_key}} and its revision in references.
