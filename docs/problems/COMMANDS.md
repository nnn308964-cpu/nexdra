# A model writes shell commands on your system

**The problem.** A model can propose any command. If it runs unchecked, one bad suggestion or one injected instruction in a file can do real damage.

**What Nexdra does.** Every tool call goes through one permission engine, and the default is deny. Each decision has a reason and a risk tier
(GREEN, YELLOW, RED, CRITICAL). In ACS mode the agent gets scoped, temporary capabilities that can be revoked; CRITICAL actions always ask.
Policy rules need a written reason and are audited. The model cannot change modes or rules.

**Try it.**

```text
/permission                 shows the agent's permission mode
/capabilities refactor the parser   predicts what a task will need and how each need would be handled
/rules                      lists the rules and their reasons
```

**Limits.**

- **No operating-system sandbox.** A command you approve runs with your account's rights and can reach anything your account can.
- The engine decides from what the command says it will do; it cannot see the intent behind it.
