# Conversational control (first slice)

Status of `NEXDRA_CONVERSATIONAL_HARNESS_CONTROL_SPEC.md` (CHC-SPEC-001) in this code base. The audit that preceded the work is
[CONVERSATIONAL_CONTROL_AUDIT.md](CONVERSATIONAL_CONTROL_AUDIT.md). The version is the one in the `VERSION` file.

## What a person sees
A permission question arrives as a chat message: what is asked, on what, why, the risk, and "reply yes to allow once or no to decline". The person
types the answer. Only an exact yes or no counts ("yes, but only b.txt" approves nothing and the question stays open). There is no picker, menu or approval card: the question is a chat message from the assistant (what it wants to do, on what, why, the risk, "reply yes or no") and you answer by typing in the normal message box, in the CLI, the web page and the terminal screen. The host judges your words: a plain yes or no in English or Arabic counts ("yes", "sure thing", "absolutely", "ايوه", "no", "not now", "لأ", "مش موافق"); anything that adds a condition or another request ("yes, but only b.txt", "ok and also delete b") approves nothing and the question stays open, with a notice. End of input or Ctrl-C answers no; silence never approves. There is no setting that brings a menu back (`NEXDRA_CHAT_APPROVAL` was removed). Scripted runs (`--yes`, `--json`) never ask in chat. The old card buttons still exist in the host protocol for other clients that send `approval_response`; the first-party interfaces do not use them. Approving "for the rest of the session" is not a typed option: operations that allow it are asked again.

## How it is enforced (all host-side, no model involved)
| Rule | Where | Tested by |
|---|---|---|
| The model proposes, never authorizes; text from a file, tool, web page or agent can never answer a question | `envelope.rs` (`may_instruct`), `pending.rs::reply` | `the_wrong_person_the_wrong_conversation_and_non_user_content_never_answer` |
| Yes/no is exact; anything longer or mixed is Unclear | `pending.rs::classify_reply` | `only_an_exact_yes_or_no_counts`, `with_two_different_operations_open_an_irrelevant_or_mixed_reply_approves_neither` |
| A question binds principal, session, conversation, operation, target, expiry, nonce, turn | `pending.rs::Pending` | `several_questions_across_sessions_and_conversations_are_only_answered_inside_their_own_scope` |
| An old or replayed yes approves nothing; a turn must come after the question | `pending.rs` (turn order) | `a_yes_cannot_be_used_twice_and_a_replayed_or_older_turn_is_refused` |
| Two or more open questions: a bare yes or no is ambiguous, nothing changes; a named one resolves only itself | `pending.rs::reply_inner` | `an_unclear_reply_approves_nothing_and_two_open_questions_make_yes_ambiguous`, `answering_one_of_three_leaves_the_others_open_and_a_settled_question_cannot_be_answered_again`, host `irrelevant_text_and_mismatched_ids_approve_nothing_even_with_several_questions_open` |
| A question that names an unknown id never falls back to "whatever is waiting" | `conversational.rs::typed` | host `unclear_words_and_a_wrong_question_id_approve_nothing`, e2e `a_typed_yes_approves_the_waiting_command_and_unclear_words_do_not` |
| Silence, cancel, closed input or a late yes never approve; the record closes | `conversational.rs::lapse`, `Store::expire_due` | `revalidation_after_the_reply_can_still_refuse_and_expiry_closes_the_question`, `a_lapsed_wait_closes_the_record_and_the_text_names_what_is_asked` |
| Nothing runs without the full walk (reply → revalidate → authorized → executing) | `pending.rs` state machine | `nothing_executes_without_the_full_walk_and_a_yes_for_one_question_cannot_authorize_another` |
| Pending questions survive a restart; expired ones are not revived; the nonce is not in the safe view | `pending.rs::Store::open` | `the_store_survives_a_restart_...` |
| Hard-denied operations (disable ACS, edit policy, clear audit, reveal credentials) are POLICY_DENIED at creation | `operations.rs` | `irreversible_or_bulk_work_asks_fresh_and_protective_layers_are_closed_to_chat` |
| Every-time operations cannot be granted for a session | `conversational.rs::card` | host `the_card_and_the_typed_route_settle_the_same_record_...` |
| The real binary, end to end (typed yes, unclear, wrong id, replay, typed no leaves no effect) | `nexdra-host terminal` | `host/tests/terminal_e2e.rs` (two new tests) |
| CLI relays words untouched, asks again after a notice, never decides | `session.ts` | `test/chat_approval.test.ts` |

## Talking while something is waiting or running
| What happens | Detail |
|---|---|
| A question is open and you write something else | The model answers it. The question stays open. |
| You change the request | The affected question is withdrawn and the agent re-plans. Anything new that needs permission is asked again. |
| You cancel | Open questions are withdrawn and the task stops. |
| Nothing is waiting | The agent reads the message before its next model call. If the run ends first, you are told which messages were not read. |
| The model cannot be reached | The message is kept for the agent and you are told it was noted. A clear yes or no still works. |

The model words the question (8 seconds at most, otherwise the English text is used); the category, target and "yes / no" are always appended by the host.
The web page and the terminal screen accept messages during a run. The classic line prompt accepts them only while a question is waiting.

## Restrictions made in chat
`policy.restrict {path, level: deny|ask, reason}` adds write and delete rules on one folder or file. `policy.lift {restriction, path}` removes them after you are
asked; the path must be the covered one. `policy.allow_exception {restriction, path, agent?, reason}` opens one folder inside a restriction, for everyone or for
one agent card id, and is asked every time; `policy.remove_exception {exception}` takes it back. An exception only stops that restriction's file rules
from applying there; it grants nothing else, and shell commands are still asked about. `locks.inspect` lists restrictions and state-folder locks. Limits, stated plainly:
- While any restriction is active, **every shell command is asked about, in every project**, because a command's writes cannot be known beforehand.
- Extension and MCP tools that declare network use or side effects are asked about; one that changes local files without declaring the path is not
  covered, and neither is input typed into an already running terminal session.
- No broad ALLOW rules from chat (the existing permission grant and revoke operations cover grants).

## Memory manager
`memory` tool actions added: `list` (one named scope, paged), `delete_selected` (exact ids, `confirm_count` must match, whole batch refused if any id is
unreadable, verified by re-query), `clear_scope` (one explicit scope, no wildcard or "all", `confirm_scope` must repeat it, export written first and the
call refuses if the export fails, verified empty, other scopes untouched). Tests: `capabilities/memory_tools/tests/e2e.rs` (three new tests).

## Operation registry
`nexdra-host operations` lists every operation with its authorization mode, risk, verification and whether it is built. Entries marked `implemented=false` are
refused honestly, not faked.

## Not done (gaps, stated plainly)
- Final VERIFIED/FAILED of a generic engine approval is not recorded: the record ends EXECUTING after a yes. Memory operations verify by re-query inside the tool, but that result is not yet written back to the record.
- The pending store is durable only for `run` and (in memory) for `serve` and `terminal`; a restart of `serve` forgets open questions (they time out anyway).
- Typed replies work in the CLI, the web page (through `POST /v1/requests/<id>/approval` with `{"text": ...}`, or the WebSocket `approval` message with `text`) and the terminal screen. The web page was exercised end to end through the real bridge and host (unclear reply keeps the question open, yes allows, no declines) but not in a real browser.
- Of the managers, two operations are deliberately not built: `agents.manage` and `updates.apply` (reasons in docs/UNIFIED_ROADMAP_STATUS.md). All other registered operations have a handler or an existing tool behind them.
- Remote channels: no nonce/MAC on `approval_reply` beyond the existing authenticated bridge; request IDs and tokens are separate, IP is never identity.
- The "Turbo profile" named in the spec was not found in the code base, so nothing was built for it.
- Provenance labels exist (`envelope.rs`) but are not yet attached to every tool result in the agent loop.
- Not run on macOS, Windows, Termux or ARM32.
- Messages during a run were tested with scripted model replies only, not with a real provider.

## How typed answers are read

The host asks a short model call whether your reply means yes, no or unclear, given the question and your words. Only a clear, unconditional yes allows the action; a clear no declines; anything with a condition, a change, a question or a different request ("yes, but only a.txt") is unclear and the question stays open. If the model cannot be reached, only an exact "yes" or "no" counts. Your question and reply go to your model provider, as the rest of the run does. Set `NEXDRA_REPLY_JUDGE=0` to use exact words only. Not verified against a real provider in this release.

## Registering a new operation (for developers)

An operation is something the AI can ask to do by id. It exists only if every step below is done; the tests in `kernel/src/operations.rs` fail if one is missing.

1. **Registry row** in `REGISTRY` (`kernel/src/operations.rs`): id, manager, title, capability, risk, how it is authorized, whether it can be undone, how the result is verified afterwards (read back, never trusted from the call's own return value), and `implemented`. If you change an existing row's meaning, raise its `version`: approvals given for the old version are then void (`Dispatcher::execute` cancels them).
2. **Documentation row** in `DOCS`: aliases (English and Arabic), one example in each language, inputs as `name:type`, how approval works, and the handler as `Handler::Real { file, func }`. The test checks that the file really contains that function. Use `Handler::NotImplemented` and `implemented=false` if the work cannot be done yet; it is then refused honestly.
3. **Handler**: register a function with `Dispatcher::register(id, handler)`; the host does this in `host/src/session.rs` (see `host/src/admin_ops.rs` for a complete example). The handler must do the real work and return an error when it did not happen. A handler that returns success for a refused action is a bug.
4. **Tests**: one that runs it through `Dispatcher::execute` with a recorded approval, one for each refusal (wrong parameters, other principal, Emergency Lockdown), and one that reads the result back.

`nexdra-host operations` lists the registry with its `registry_version`, a short digest that changes whenever any row is added, removed or redefined. Anything cached from the registry should store it and be dropped when it differs.
