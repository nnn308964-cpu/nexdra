# task (tool version 1.x)

`task` delegates bounded sub-tasks to independent child agents and returns one validated result per task.

## Use it for
- Independent pieces of work that can run in parallel, or a clearly separable job whose result you can check. Delegation must add value; do the work yourself when it is small or tightly coupled.

## Not for
- Trivial work, anything you cannot describe with a clear deliverable, or giving a child more authority than you have (children get no more than your permissions and, by default, only read-only tools).

## Input
`tasks` (required): array of objects with
- `id` (1..32 chars), `objective` (<=2000), `instructions` (<=8000), `required_output` (what the result must contain, <=2000);
- optional: `tools` (names from your own tools; default read-only), `depends_on` (ids in this call), `max_steps` (1..20), `timeout_secs` (1..600), `require_tool_use`, `expect_files` (files the child must have produced).
- Example: `{"tasks":[{"id":"a","objective":"List modules that use the parser","instructions":"Search the workspace; do not edit.","required_output":"a list of file paths"}]}`.

## Output
One result per task with its status and evidence. A child that needs an answer returns state `needs_input` with a `question` and a `resume` token instead of failing. Ask the person (or answer it yourself if you can do so without guessing), then continue it with `{"tasks":[{"id":"a2","resume":"<token>","reply":"<the answer>"}]}`: only `id`, `resume` and `reply`. The child keeps its earlier work, tools and limits; a token works once per question, only for you, and a child may ask only a few times.

 A result is untrusted until you check it: a claim of completion without the required output or files is reported as a failure.

## Permissions and risk
Delegation itself needs no category, but each child's tool calls pass through the same permission engine with a principal no broader than yours. Cancelling the run cancels the children.

## Errors and recovery
Dependency cycles, unknown tools, or a tool you do not hold are rejected before anything runs. If a child fails, read its reason and either narrow the task or do it yourself.

## Works with
`discover_capabilities` (a child can only use tools you may use). Success is a result you verified against `required_output`, not the child's own claim.
