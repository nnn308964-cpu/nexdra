# A crash or a closed terminal loses the work

**The problem.** A phone kills the app, a terminal closes, the process crashes, and the conversation and its context are gone.

**What Nexdra does.** Conversations are saved and can be reopened with `/conversations`; the next request continues them. The event log
is checksummed, so damage is detected rather than silently used. `/recover` reports on the durable state and repairs what it can. A request
cut off by a crash, a kill or a deadline keeps a checkpoint that the next request of the same conversation picks up.

**Try it.**

```text
/conversations
/recover
/execution status
```

**Limits.**

- An execution **plan** is not resumed step by step after a crash, so a step with an external effect could be repeated if you ask again.
  Resuming plans without repeating effects is planned, not implemented.
- State is checksummed, not encrypted.
