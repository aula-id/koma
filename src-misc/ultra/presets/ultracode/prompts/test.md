Test task {{task}}: {{title}}

Spec:
{{spec}}

The candidate (this task merged onto the integration branch) is checked out in your worktree, and the room has already run the project's tests on it. Judge whether tests cover the spec's behaviour, including its failure cases. Add the tests that are missing, run them, and say what you ran and what passed. Publish your report with put_test_report under the key {{test_key}} (expected_revision 0): verdict pass, or fail with must_fix listing what the author must fix. Then call group_task_complete once with outcome passed, citing {{test_key}} and its revision in references. You have no git: the room commits the tests you add.
