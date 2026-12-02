# team_create / team_list / team_delete (tool version 1.x)

Named groups of agents for coordinating many agents. `team_create {name, members[], purpose?}` creates or replaces a team (names: letters, digits, `-`, `_`; up to 100 teams, 200 members). `message_send {to: "team:NAME", text}` delivers one copy to every member except the sender; each member reads it with `message_read`. A team is only a list of names: it does not start agents.
