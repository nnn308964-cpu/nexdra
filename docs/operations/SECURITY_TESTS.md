# Security properties and the tests that check them

Every row names an existing test for the property. Only some rows were mutation-checked (disable the safeguard, see the test fail); see TEST_REPORT.md per stage. All run in
`cargo test --workspace` on Linux x64. None of this replaces an independent security review, which has not been done.

| Property | Test (crate / file) |
|---|---|
| Default deny, approvals cannot override a deny | kernel `permissions::tests::default_is_deny_without_category`, `approval_can_never_override_a_deny` |
| Path traversal, absolute escapes, symlink escapes denied | kernel permissions tests; builtin_tools `read_cannot_escape_the_workspace`, `symlinks_cannot_be_used_to_escape` |
| Children cannot exceed parents | kernel `children_cannot_escalate`; orchestration `children_run_under_narrower_principals_and_cannot_escalate` |
| Dangerous commands never run | builtin_tools `dangerous_commands_never_run_even_with_all_privileges_and_approval` |
| Child process environment is cleared | kernel `child_environment_is_cleared_except_allowlist_and_explicit_vars`; extensions `the_extension_process_does_not_inherit_the_environment`; builtin_tools `environment_is_not_inherited` |
| Starting external code needs EXECUTE + approval | kernel `spawning_a_module_requires_execute_and_approval`; extensions `starting_an_extension_needs_execute_authority_and_approval`; architecture test `ungated_process_spawning_is_not_used_by_production_code` |
| Tool contents never in events | builtin_tools `file_contents_never_appear_in_events`; tool_registry `events_never_contain_tool_input`; orchestration `task_events_never_contain_objectives_or_results`; host e2e (no file content in events) |
| Runtime storage unreachable by tools | builtin_tools `the_store_is_unreachable_by_path_even_inside_the_workspace`; host `the_state_directory_is_unreachable_for_tools_even_inside_the_workspace` |
| Extension paths confined by the kernel; hooks only restrict, fail closed; skills cannot claim permissions | extensions tests (16) |
| Approvals without a person are declined | host `without_a_user_to_answer_approvals_are_declined`; CLI test "without a terminal approvals are declined" |
| Secrets never stored in memory / config | state `memory_refuses_secrets_and_bad_input_and_keeps_trust_labels`; kernel `config::tests::rejects_secrets_unknown_features_and_bad_types` |
| Corruption detected, not skipped | state `corruption_in_the_middle_is_an_error_not_skipped`, `a_real_process_killed_while_writing_leaves_a_recoverable_log` |
| No third-party dependencies / no hard-coded secrets | architecture tests; `scripts/audit.py` (tested by `scripts/test_audit.py`) |

Known weaknesses (no OS sandbox, command analysis is a heuristic, extensions run with the user's OS rights) are in
ALPHA_RELEASE_NOTES.md and docs/FEATURES.md.
