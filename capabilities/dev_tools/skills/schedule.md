# schedule_create / schedule_list / schedule_delete / schedule_due (tool version 1.x)

Records prompts to run later. Times are UTC. A schedule does not run by itself: `schedule_due` returns what is due now (and advances recurring ones, one-shot ones are removed); whoever drives the session runs those prompts.

- `schedule_create {prompt, cron}`: five fields `minute hour day-of-month month day-of-week`, supporting `*`, lists `1,2`, ranges `1-5`, steps `*/15`, and month/day names. If both day fields are restricted, either may match (classic cron).
- `schedule_create {prompt, delay_seconds}`: runs once after the delay.
- A run missed while nobody was driving is reported once, not repeated for every missed minute. Up to 100 schedules.
