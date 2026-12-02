# message_send / message_read / agent_list (tool version 1.x)

A mailbox shared by agents that use the same state directory.
- `message_send {to, text, from?}` leaves a message. `message_read {agent}` returns that agent's unread messages and marks them read (`peek: true` leaves them unread). `agent_list` shows names and unread counts.
- Delivery is by polling: the recipient sees a message only when it calls `message_read`. Messages are not pushed into a running agent.
