NEXDRA

Complete Architecture Specification V1.0

Project Type: Modular Autonomous AI Agent Runtime
Architecture: Layered · Event-Driven · Model-Agnostic · Cross-Platform · Evolutionary
Languages: Rust · Python · TypeScript
Target Platforms: Windows · Linux · Android (Termux)
Architecture Philosophy: Minimal Core, Maximum Extensibility

---

PART I — PROJECT VISION

1. What is Nexdra?

Nexdra is a general-purpose, autonomous AI Agent Runtime designed to execute complex tasks through AI models, tools, subagents, memory, and extensible capabilities.

It is not simply a chatbot, an agent framework, or a collection of scripts.

It is an independent execution environment for AI agents.

Its architecture must allow developers to:

- Build and run autonomous agents.
- Connect different AI model providers.
- Discover and register models automatically.
- Select the most suitable model for each task.
- Execute local and external tools.
- Delegate work to specialized subagents.
- Manage context and long-term memory.
- Add new capabilities without modifying the core.
- Replace entire components without rewriting dependent components.
- Modify the architecture safely as requirements evolve.
- Run the same system across multiple operating systems and hardware architectures.

2. Core Architectural Principles

Every architectural decision must respect these principles.

1. Modularity: Every major subsystem must be independently maintainable and replaceable.
2. Layer Separation: Each layer must have a clearly defined responsibility.
3. Event-Driven Communication: Important interactions and state transitions must be represented through events.
4. Contract-Based Integration: Components communicate through stable, versioned contracts.
5. Model Agnosticism: The runtime must not depend on a particular AI provider or model.
6. Cross-Platform Design: Platform-specific functionality must be isolated behind platform adapters.
7. Minimal Dependencies: Prefer standard libraries and small internal implementations over unnecessary external packages.
8. Extensibility: New tools, agents, providers, skills, hooks, and integrations must be installable without modifying the core.
9. Evolutionary Architecture: Architectural changes must be supported through migrations and compatibility mechanisms.
10. Centralized Identity: System identity and shared configuration must have a single source of truth.
11. Security by Design: AI-generated instructions must never be treated as authorization.
12. Observable Execution: Every important operation must be traceable.
13. Failure Recovery: Component failures must not silently corrupt the entire runtime.
14. No Artificial Limitations: Avoid arbitrary restrictions that are not justified by security, hardware, or resource requirements.

---

PART II — SUPPORTED PLATFORMS

3. Cross-Platform Requirements

Nexdra must use one shared architecture across all supported platforms.

Windows

- Windows x64.
- Windows ARM64.
- Native process management.
- Windows filesystem integration.
- PowerShell support.
- Optional Bash support through an installed compatible shell.

Linux

- Linux x64.
- Linux ARM64.
- Linux ARMv7 where dependencies and compiler targets permit.
- Native process execution.
- Filesystem and terminal integration.
- Shell support.

Android through Termux

- Android ARM64.
- Android ARM32 / ARMv7.
- Termux filesystem environment.
- Termux process execution.
- Android-specific resource limitations.
- Restricted background execution awareness.
- CPU and memory-aware operation.

The architecture must not assume that desktop operating-system capabilities are available on Android.

Platform Compatibility Rule

Every capability must have a platform compatibility declaration.

A feature can be:

- Supported.
- Supported with limitations.
- Optional.
- Unsupported on the current platform.

Nexdra must never claim that an operation succeeded merely because its interface exists.

Cross-compilation alone does not prove platform support. Actual builds and runtime tests are required.

---

PART III — PROGRAMMING LANGUAGES

4. Language Responsibilities

Nexdra uses three primary languages.

Rust — Core Runtime and Kernel

Rust owns:

- Core lifecycle.
- Agent execution coordination.
- Permission enforcement.
- Event infrastructure.
- Module lifecycle management.
- Tool execution control.
- Process supervision.
- Core contracts.
- Platform abstraction.
- Critical state transitions.

Rust is the authority for security-sensitive execution decisions.

Python — AI and Flexible Runtime

Python owns:

- Model provider integrations.
- Model discovery adapters.
- Model routing logic.
- Prompt management.
- AI-facing integrations.
- Flexible agent implementations.
- Specialized agent logic.
- External integrations where appropriate.

Python components must communicate through documented contracts.

TypeScript — User and Developer Interfaces

TypeScript owns:

- Main CLI interface.
- Interactive terminal experience.
- Session interaction.
- Developer-facing commands.
- Extension development interfaces where appropriate.
- Presentation of runtime events and execution traces.

A minimal Rust recovery interface should remain available for essential maintenance commands if the TypeScript runtime is unavailable.

Important Rule

Do not implement identical business logic independently in Rust, Python, and TypeScript.

Every responsibility must have one authoritative implementation.

---

PART IV — LAYERED ARCHITECTURE

5. Architecture Overview

Nexdra is organized into replaceable layers.

Layer 0 — Platform and Bootstrap

Responsible for:

- Detecting the operating system.
- Detecting processor architecture.
- Checking runtime prerequisites.
- Initializing required directories.
- Loading configuration.
- Starting the core runtime.
- Checking system capabilities.

Layer 1 — Core Kernel

The central authority of Nexdra.

Components:

1. Runtime Supervisor

- Starts components.
- Monitors their health.
- Detects failures.
- Coordinates shutdown.
- Restarts eligible components.

2. Event Bus

- Publishes events.
- Routes events.
- Manages subscriptions.
- Supports asynchronous interactions.
- Isolates subscribers.

3. Permission Engine

- Evaluates execution requests.
- Enforces permission rules.
- Requests user approval when necessary.
- Prevents permission escalation.

4. Module Registry

- Registers available modules.
- Validates manifests.
- Tracks module versions.
- Tracks dependencies.
- Maintains module status.

5. Contract Registry

- Maintains interface definitions.
- Tracks contract versions.
- Checks compatibility.

6. Configuration Manager

- Loads shared configuration.
- Validates changes.
- Applies safe runtime configuration updates.

7. Identity Manager

- Manages system identity.
- Provides centralized naming information.
- Publishes identity change events.

Layer 2 — Agent Runtime

Responsible for agent execution.

Components:

Agent Loop
The central execution cycle.

Request Manager
Manages incoming requests, sessions, identifiers, and execution limits.

Tool Registry
Provides access to registered tools.

Execution Controller
Coordinates model responses, tool calls, and execution results.

Agent State Manager
Maintains the current execution state.

Layer 3 — Intelligence System

Components:

- Model Provider Manager.
- Model Discovery.
- Model Registry.
- Capability Profiler.
- Dynamic Model Router.
- Prompt Manager.
- Model Request Normalizer.
- Response Normalizer.

This layer must remain independent of the Agent Loop implementation.

Layer 4 — Capabilities

Contains:

- Built-in tools.
- External tools.
- Skills.
- Hooks.
- MCP integrations.
- Custom modules.
- Specialized capabilities.

Layer 5 — Multi-Agent and Orchestration

Contains:

- Task Manager.
- Subagent Manager.
- Delegation Engine.
- Execution Coordinator.
- Result Aggregator.
- Task Dependency Manager.

Layer 6 — Context, Memory and State

Contains:

- Context Manager.
- Conversation History.
- Working Memory.
- Episodic Memory.
- Semantic Memory.
- Persistent State.
- Event Log.
- Snapshot Manager.
- Artifact Storage.

Layer 7 — Interfaces

Contains:

- TypeScript CLI.
- Recovery CLI.
- Developer Commands.
- Runtime Monitoring.
- Session Visualization.

---

PART V — AGENT EXECUTION ENGINE

6. Agent Loop

The Agent Loop is the most important execution component.

Its responsibility is to coordinate the agent's interaction with the model, tools, and environment.

Execution Cycle

1. Receive user request.
2. Create execution context.
3. Validate request against system policies.
4. Determine task requirements.
5. Retrieve relevant context and memory.
6. Select the most suitable model.
7. Load the applicable prompts.
8. Send the normalized model request.
9. Receive model response.
10. Determine whether the response requires a tool.
11. Validate the tool request.
12. Perform permission evaluation.
13. Execute the authorized tool.
14. Collect the result.
15. Update execution context.
16. Continue the cycle when necessary.
17. Produce the final result.
18. Persist relevant state and execution events.

Execution Controls

The Agent Loop must support:

- Maximum execution steps.
- Time budgets.
- Token budgets.
- Cost budgets.
- Cancellation.
- Retry policies.
- Tool execution timeouts.
- Failure handling.
- Context limits.
- Loop detection.

These controls must be configurable.

The agent must not execute indefinitely.

Agent State Machine

States:

- IDLE
- INITIALIZING
- RUNNING
- WAITING_FOR_MODEL
- WAITING_FOR_TOOL
- WAITING_FOR_PERMISSION
- DELEGATING
- PAUSED
- COMPLETED
- FAILED
- CANCELLED

All meaningful transitions must be observable.

---

PART VI — BUILT-IN TOOLS

7. Core Tool System

Built-in tools must be available independently of third-party extensions.

Each tool must expose:

- Unique identifier.
- Name.
- Description.
- Input schema.
- Output schema.
- Permission requirements.
- Execution handler.
- Version.
- Platform compatibility.
- Timeout policy.

7.1 Bash / Shell

Executes local commands.

Requirements:

- Support Bash where installed.
- Support PowerShell on Windows.
- Support Termux shell environments.
- Support platform-native command profiles.
- Capture stdout and stderr.
- Capture exit codes.
- Support timeouts.
- Support cancellation.
- Support working-directory restrictions.
- Support environment restrictions.
- Respect permission policies.

Do not silently translate commands between incompatible shells.

7.2 Read

Reads authorized resources.

Capabilities:

- Read files.
- Read selected directories.
- Read bounded content ranges.
- Inspect file metadata.
- Return structured results.

7.3 Write

Writes authorized data.

Capabilities:

- Create files.
- Modify files.
- Apply controlled patches.
- Create directories.
- Validate destination paths.
- Protect files outside authorized workspaces.

7.4 Grab

Resource retrieval tool.

Its adapters may retrieve approved content from:

- Local files.
- Configured data sources.
- External resources.
- Supported integrations.

All network access must pass through applicable network permissions.

7.5 Task

Task orchestration tool.

Capabilities:

- Create tasks.
- Delegate tasks to subagents.
- Track execution.
- Track dependencies.
- Receive results.
- Manage failures.
- Cancel tasks.

7.6 TodoWrite

Manages the agent's working task checklist.

Capabilities:

- Create checklist items.
- Update progress.
- Mark items complete.
- Reorder tasks.
- Associate checklist items with task identifiers.

TodoWrite is a progress-management tool, not a replacement for Task Manager.

---

PART VII — PERMISSION SYSTEM

8. Permission Architecture

All execution must pass through the Permission Engine.

The model cannot directly execute tools.

Permission Flow

Tool Request → Schema Validation → Permission Evaluation → Approval if Required → Execution → Result.

Permission Categories

- READ
- WRITE
- EXECUTE
- NETWORK
- DELETE
- INSTALL
- ACCESS_SECRET
- EXTERNAL_SIDE_EFFECT
- ADMINISTRATION

Permission Decisions

- ALLOW
- DENY
- REQUIRE_APPROVAL

Security Rules

1. Deny dangerous operations by default.
2. A model prompt cannot override system permissions.
3. Subagents cannot inherit more authority than their parent.
4. Hooks cannot bypass authorization.
5. MCP tools must undergo the same authorization process.
6. Destructive operations must have explicit safeguards.
7. External side effects require appropriate authorization.
8. Every permission decision must produce an auditable record.

Platform-Specific Isolation

Use available operating-system facilities through adapters.

If a platform cannot provide a particular isolation capability, Nexdra must report the limitation and use a safer restricted mode instead of pretending that sandboxing exists.

---

PART VIII — MODEL-AGNOSTIC INTELLIGENCE

9. Unified Model Interface

All AI model providers must communicate through a unified interface.

The runtime must not depend on the API structure of any specific provider.

The normalized interface must support, where available:

- Text generation.
- Streaming.
- Tool calling.
- Structured responses.
- Multimodal input.
- Cancellation.
- Usage reporting.
- Context limits.
- Model capability information.
- Error normalization.

A provider adapter converts between its native API and the Nexdra interface.

Provider Independence

Initial integration targets may include:

- OpenAI.
- Anthropic.
- Google Gemini.
- Qwen-compatible providers.
- Ollama.
- Other OpenAI-compatible APIs.
- Custom local and remote endpoints.

No provider is mandatory.

---

10. Automatic Model Discovery

Create a dedicated Model Discovery component.

Responsibilities:

- Discover available local models.
- Retrieve provider model lists when supported.
- Read configured endpoints.
- Detect model availability.
- Retrieve capability metadata.
- Perform connection checks.
- Register discovered models.
- Update availability.
- Remove stale availability status without destroying stored configuration.

Discovery mechanisms differ between providers.

A provider that does not expose a model-list endpoint must support manual registration or another documented discovery mechanism.

Do not assume every provider can be discovered identically.

11. Model Registry

Each model record should describe:

- Model identifier.
- Display name.
- Provider.
- Endpoint.
- Capabilities.
- Context limits.
- Output limits.
- Streaming support.
- Tool-calling support.
- Vision support.
- Current availability.
- Performance observations.
- Pricing information when available.
- Verification status.
- Discovery source.
- Last successful connection.

Unknown capabilities must remain UNKNOWN rather than being guessed.

12. Dynamic Model Router

The Model Router automatically chooses a suitable model for each request.

Routing Factors

1. Task type.
2. Required capabilities.
3. Expected reasoning difficulty.
4. Programming ability when applicable.
5. Context requirements.
6. Response quality requirements.
7. Speed.
8. Cost.
9. Availability.
10. Privacy constraints.

Selection Process

First, eliminate models that cannot meet mandatory requirements.

Then rank the remaining candidates according to task suitability and configured preferences.

Routing Modes

- Automatic.
- Manual Override.
- Preferred Model.
- Budget-Constrained.
- Quality-Priority.
- Local-Only.
- Privacy-Restricted.

Fallback

When a selected model fails:

- Determine whether the failure is recoverable.
- Search for another compatible model.
- Check its capabilities.
- Re-evaluate permissions and budgets.
- Retry only when policy permits.

Always report model changes when they materially affect execution.

---

PART IX — CONTEXT MANAGEMENT

13. Context Manager

Context and Memory must be separate systems.

Context represents information needed during the current execution.

Responsibilities:

- Conversation history selection.
- Current task state.
- Tool results.
- Relevant memories.
- Relevant project data.
- System instructions.
- Token budgeting.
- Context compression.
- Context prioritization.
- Context restoration.

Context Assembly

The manager constructs a normalized context using multiple sources.

Each item should have:

- Source.
- Timestamp.
- Relevance.
- Trust level.
- Token estimate.
- Sensitivity classification.

Context Optimization

When limits are approached:

1. Remove irrelevant low-priority information.
2. Summarize older information.
3. Preserve active task requirements.
4. Preserve critical instructions.
5. Preserve important tool results.
6. Retrieve relevant information from Memory when needed.

Do not silently discard critical execution constraints.

---

PART X — MULTI-AGENT SYSTEM

14. Subagent Architecture

Subagents are independent execution instances controlled by the parent agent through Task Manager.

Parent Agent Responsibilities

- Understand the complete request.
- Divide complex work.
- Choose appropriate subagents.
- Assign tasks.
- Set execution constraints.
- Monitor progress.
- Validate results.
- Combine outputs.

Subagent Responsibilities

- Execute assigned tasks.
- Use only authorized capabilities.
- Maintain independent context.
- Report progress.
- Produce structured results.
- Report failures explicitly.

Delegation Contract

Every delegated task should define:

- Task ID.
- Parent ID.
- Objective.
- Instructions.
- Required output.
- Available tools.
- Permissions.
- Resource budget.
- Deadline.
- Completion conditions.

Safety

- Child agents inherit equal or fewer permissions.
- Children cannot modify parent permissions.
- Tasks must support cancellation.
- Delegation depth and concurrency must be controlled.
- Results must be validated before acceptance.
- Subagents must not claim completion without evidence.

Initial Agent Types

Do not hardcode a large collection of agents.

Start with generic capabilities and introduce specialized agents as modules.

Examples:

- Research.
- Coding.
- Analysis.
- Planning.
- Testing.
- Documentation.

---

PART XI — EXTENSION SYSTEM

15. Universal Extension Architecture

The extension system allows capabilities to be added without changing the core.

Supported extension types:

Tools

Executable capabilities with declared schemas.

Skills

Reusable task instructions, workflows, and capability descriptions.

Hooks

Event-triggered integration points.

MCP

Connections to external MCP servers and tools.

Agents

Specialized agents with declared capabilities and policies.

Providers

New AI model integrations.

Backends

Alternative storage, memory, context, and service implementations.

16. Module Manifest

Every extension must have a manifest.

Example:

{
"module_id": "example-research-tool",
"name": "Research Tool",
"version": "1.0.0",
"type": "tool",
"runtime": "python",
"contract_version": "1",
"permissions": ["NETWORK", "READ"],
"events_published": [],
"events_subscribed": [],
"dependencies": [],
"entrypoint": "main.py"
}

The real manifest schema must be versioned and validated.

17. Hot-Plugging

Nexdra must support:

- Module discovery.
- Manifest validation.
- Dependency validation.
- Permission validation.
- Registration.
- Activation.
- Deactivation.
- Removal.
- Safe updates.
- Compatibility checks.

Module Lifecycle

DISCOVERED → VALIDATING → REGISTERED → INITIALIZING → ACTIVE → DRAINING → STOPPED.

Failures must result in a controlled FAILED state.

Isolation Strategy

Prefer process-isolated modules for cross-language extensions.

Use stable process communication instead of relying on incompatible Rust, Python, and TypeScript in-process binary interfaces.

The initial transport should be small and portable, such as versioned JSON messages over standard input/output.

Do not automatically execute arbitrary discovered files.

---

PART XII — EVENT-DRIVEN ARCHITECTURE

18. Event-First Communication

Important interactions must be represented as events.

The Event Bus is responsible for:

- Publication.
- Subscription.
- Routing.
- Dispatch.
- Failure handling.
- Observability.

Three Interaction Types

Commands: Requests to perform an operation.

Examples:

- ExecuteTool.
- CreateTask.
- UpdateIdentity.

Events: Reports of something that already happened.

Examples:

- ToolExecutionCompleted.
- TaskCreated.
- ModelSelected.
- PermissionDenied.
- IdentityUpdated.

Queries: Requests for existing information.

Examples:

- GetTaskStatus.
- GetModelCapabilities.
- GetModuleStatus.

Do not use events for every internal function call. Use direct calls for simple, local operations where event decoupling adds no value.

19. Event Envelope

Each event should include:

{
"event_id": "evt_001",
"event_type": "tool.execution.completed",
"schema_version": 1,
"timestamp": "ISO-8601",
"source": "agent-runtime",
"correlation_id": "task_123",
"causation_id": "evt_000",
"payload": {}
}

Use:

- Unique event identifiers.
- Correlation identifiers.
- Causation identifiers.
- Versioned schemas.
- Explicit timestamps.
- Structured payloads.

Event Categories

Agent Events

- agent.created
- agent.activated
- agent.paused
- agent.completed
- agent.failed

Model Events

- model.discovered
- model.registered
- model.selected
- model.request.started
- model.response.received
- model.unavailable

Tool Events

- tool.registered
- tool.requested
- tool.permission.checked
- tool.execution.started
- tool.execution.completed
- tool.execution.failed

Task Events

- task.created
- task.delegated
- task.started
- task.progress.updated
- task.completed
- task.failed
- task.cancelled

Module Events

- module.discovered
- module.registered
- module.activated
- module.failed
- module.removed

System Events

- system.started
- system.stopping
- system.stopped
- system.recovery.started
- system.recovery.completed
- identity.updated
- configuration.updated

20. Durable Event Log

Important domain events must be persistently recorded.

Use an append-oriented event journal initially, with snapshots to support recovery.

The initial implementation can use a simple versioned JSON Lines format and a single controlled writer.

Requirements:

- Recover after interrupted writes.
- Detect malformed records.
- Preserve valid historical records.
- Support snapshots.
- Support event replay for selected state.
- Support event filtering.
- Retain correlation information.
- Avoid recording secrets.

Selective Event Sourcing

Do not make every internal variable event-sourced.

Use event replay for selected durable state such as:

- Task lifecycle.
- Module lifecycle.
- Permission decisions.
- Relevant execution history.
- System configuration changes.

Use snapshots when full replay becomes inefficient.

Do not claim exactly-once delivery. Design handlers to be idempotent and safely handle repeated delivery.

---

PART XIII — MEMORY MANAGEMENT

21. Memory System

Memory is different from context and event history.

Memory exists to retain useful information across executions.

Memory Types

Working Memory
Information relevant to active tasks.

Episodic Memory
Records of meaningful past interactions and execution outcomes.

Semantic Memory
Stable facts, concepts, and knowledge.

Procedural Memory
Reusable workflows and successful procedures.

Core Requirements

- Store.
- Retrieve.
- Update.
- Search.
- Validate.
- Associate sources.
- Track confidence.
- Track timestamps.
- Delete.
- Export.

Every memory record should have provenance.

Distinguish:

- Confirmed.
- Inferred.
- Uncertain.
- Unknown.

Do not treat model-generated claims as verified facts automatically.

Storage Architecture

Start with a replaceable file-based or lightweight local backend.

Avoid introducing a vector database in the first version.

Create backend contracts so additional search or vector implementations can be added later.

The Memory Backend must be replaceable without changing Context Manager.

---

PART XIV — PROMPT MANAGEMENT

22. External Prompt Architecture

No main system prompt or agent instruction should be hardcoded into business logic.

All prompts must be stored externally.

Suggested structure:

prompts/
system/
main.md
safety.md
agents/
researcher.md
coder.md
analyst.md
tasks/
planning.md
execution.md
verification.md
templates/
default.md

Prompt Manager Responsibilities

- Load prompts.
- Validate required variables.
- Render templates.
- Manage versions.
- Associate prompts with agent types.
- Reload safe changes.
- Report missing files.
- Provide fallback instructions.
- Record prompt version with execution metadata.

Security Rule

Prompts control model instructions, not actual authorization.

No prompt can bypass the Permission Engine.

A modified or malicious prompt must not grant additional system privileges.

---

PART XV — IDENTITY AND CENTRAL CONFIGURATION

23. Identity Management

Nexdra must have one authoritative identity source.

Suggested file:

config/identity.json

{
"system_id": "nexdra",
"name": "Nexdra",
"display_name": "Nexdra",
"version": "1.0.0",
"description": "Modular AI Agent Runtime"
}

Identity Properties

System ID:

- Stable.
- Unique.
- Not changed during ordinary renaming.

Display Name:

- Editable.
- Used by user interfaces.
- Used by generated presentation text.

Version:

- Managed separately from the display name.

Branding:

- Logo.
- Colors.
- Visual assets.
- Optional descriptions.

Rename Transaction

Changing the system name must:

1. Validate the new name.
2. Update the central identity record.
3. Publish identity.updated.
4. Notify relevant components.
5. Refresh interfaces and generated presentation.
6. Preserve the previous identity in the audit history.

Do not rewrite stable database IDs or protocol identifiers just because the display name changes.

24. Central Configuration

Use a minimal configuration system.

Prefer JSON for shared machine-readable configuration because the required languages already provide JSON parsers.

Possible structure:

config/
identity.json
system.json
runtime.json
models.json
permissions.json
modules.json
features.json

Configuration must support:

- Defaults.
- Validation.
- Environment overrides.
- Workspace-specific values.
- Runtime reload where safe.
- Rollback to the last valid version.

Secrets must not be stored in ordinary configuration files.

---

PART XVI — MINIMAL DEPENDENCY ARCHITECTURE

25. Dependency Policy

Nexdra must minimize third-party libraries as much as reasonably possible.

The objective is not to eliminate all dependencies. The objective is to prevent unnecessary dependency accumulation.

Rust

Prefer:

- Standard Library.
- Native process handling.
- Standard channels and threads.
- Small, carefully selected serialization support.

A JSON serialization library such as Serde is justified when required for the shared protocol.

Do not introduce a large async runtime, framework, or networking stack without a demonstrated need.

Python

Prefer Python Standard Library components:

- asyncio.
- json.
- urllib.
- http.client.
- subprocess.
- pathlib.
- logging.
- sqlite3 when applicable.
- dataclasses.
- typing.

Avoid introducing heavyweight AI frameworks simply to connect to model APIs.

TypeScript

Prefer Node.js built-in modules:

- fs.
- path.
- process.
- readline.
- child_process.
- net.
- crypto.

Avoid unnecessary CLI and UI frameworks.

General Rules

Every added dependency must have:

- A technical justification.
- A specific owner.
- A documented purpose.
- A compatibility assessment.
- A license review.
- A maintenance and security assessment.
- A replacement strategy when practical.

Do not write custom cryptography, TLS, or security-sensitive primitives.

Do not use multiple dependencies for the same function.

Dependency Audit

The build and verification system must report:

- Direct dependencies.
- Transitive dependencies.
- Unused dependencies.
- Unsupported target dependencies.
- Known security issues.
- License concerns.

No dependency should become permanent merely because it was introduced once.

---

PART XVII — EVOLUTIONARY ARCHITECTURE

26. Architecture Versioning

Version the architecture independently from application releases.

Every significant architectural change must have:

- Change ID.
- Objective.
- Motivation.
- Affected components.
- Dependency impact.
- Contract impact.
- Compatibility analysis.
- Migration plan.
- Validation plan.
- Rollback plan.

27. Migration Engine

Support safe architectural migrations.

The Migration Engine must:

1. Identify the affected components.
2. Analyze dependencies.
3. Inspect contract compatibility.
4. Prepare the migration.
5. Validate the new implementation.
6. Migrate data when necessary.
7. Activate the new implementation.
8. Verify runtime health.
9. Roll back safely when possible.

Avoid building a huge migration framework before it is necessary. Implement the smallest useful migration mechanism first.

28. Hot Configuration and Feature Flags

Support independent feature activation.

Example:

{
"features": {
"multi_agent": true,
"experimental_memory": false,
"dynamic_model_routing": true,
"distributed_execution": false
}
}

Features must have documented dependencies and safe defaults.

29. Compatibility Management

Every public module contract must have a version.

Support:

- Contract validation.
- Compatibility declarations.
- Deprecation policies.
- Migration instructions.
- Backward-compatible changes where practical.

Never silently break dependent modules.

---

PART XVIII — PORTABLE PROJECT STRUCTURE

30. Suggested Repository

nexdra/
│
├── kernel/
│   ├── supervisor/
│   ├── event_bus/
│   ├── permissions/
│   ├── contracts/
│   ├── registry/
│   ├── lifecycle/
│   └── identity/
│
├── runtime/
│   ├── agent_loop/
│   ├── request_manager/
│   ├── execution/
│   └── tool_registry/
│
├── intelligence/
│   ├── providers/
│   ├── model_discovery/
│   ├── model_registry/
│   ├── model_router/
│   └── prompt_manager/
│
├── capabilities/
│   ├── builtin_tools/
│   ├── skills/
│   ├── hooks/
│   ├── mcp/
│   └── extensions/
│
├── orchestration/
│   ├── task_manager/
│   ├── subagents/
│   └── delegation/
│
├── state/
│   ├── context/
│   ├── memory/
│   ├── event_log/
│   ├── snapshots/
│   └── artifacts/
│
├── platform/
│   ├── windows/
│   ├── linux/
│   └── android_termux/
│
├── interfaces/
│   ├── cli_typescript/
│   └── recovery_cli/
│
├── prompts/
│
├── config/
│
├── protocols/
│
├── migrations/
│
├── tests/
│   ├── unit/
│   ├── integration/
│   ├── contracts/
│   ├── security/
│   └── cross_platform/
│
└── docs/
├── architecture/
├── decisions/
├── contracts/
├── operations/
└── development/

This is a logical structure. The implementation may adjust exact folders when there is a clear technical reason, provided that architectural ownership remains intact.

---

PART XIX — OBSERVABILITY AND RECOVERY

31. Runtime Observability

Nexdra must provide:

- Structured logs.
- Event inspection.
- Task traces.
- Model selection records.
- Tool execution records.
- Permission decisions.
- Module health.
- Resource usage.
- Error classification.
- Execution duration.

Correlation

A user request must be traceable through:

- Its session.
- Its task.
- Its subagents.
- Its model calls.
- Its tool executions.
- Its events.
- Its resulting artifacts.

Do not expose secrets in logs.

32. Failure Recovery

Support:

- Agent cancellation.
- Tool timeouts.
- Provider failures.
- Subagent failures.
- Module failures.
- Partial execution recovery.
- Interrupted event-log recovery.
- Configuration rollback.
- Safe shutdown.

The system must distinguish recoverable failures from permanent failures.

---

PART XX — TESTING AND QUALITY

33. Required Testing

Every component must have appropriate tests.

Unit Tests

Validate internal component behavior.

Contract Tests

Validate communication between independently developed components.

Integration Tests

Validate complete execution workflows.

Security Tests

Validate permission boundaries and unsafe tool requests.

Failure Tests

Simulate unavailable providers, interrupted processes, malformed events, and failed modules.

Cross-Platform Tests

Test actual execution on the supported operating systems and architectures.

Architecture Tests

Verify that:

- Core does not depend on extension implementations.
- Modules respect their contracts.
- Platform-specific code stays in platform adapters.
- Prompts are external.
- Identity is centralized.
- Model providers are replaceable.
- Permission enforcement cannot be bypassed by extensions.
- Dependency growth remains controlled.

34. Definition of Done

A component is not complete merely because its source code exists or compiles.

Completion requires:

1. Implementation.
2. Defined contract.
3. Tests.
4. Error handling.
5. Permission assessment.
6. Platform compatibility assessment.
7. Documentation.
8. Integration verification.
9. Actual test results.
10. Known limitations documented.

Never report tests as passing unless they were actually executed.

---

PART XXI — IMPLEMENTATION ROADMAP

Phase 0 — Architecture and Repository Foundation

Deliver:

- Architecture documentation.
- Repository structure.
- Shared contract definitions.
- Coding standards.
- Dependency policy.
- Decision record system.

Acceptance:
Architecture boundaries are documented and validated.

Phase 1 — Minimal Kernel

Deliver:

- Rust kernel.
- Bootstrap.
- Runtime supervisor.
- Identity manager.
- Configuration manager.
- Basic module registry.
- Basic event bus.

Acceptance:
The core starts, validates configuration, publishes events, and shuts down safely.

Phase 2 — Cross-Language Protocol

Deliver:

- Versioned JSON protocol.
- Process communication.
- Rust/Python communication.
- Rust/TypeScript communication.
- Contract validation.

Acceptance:
Components in all three languages communicate without sharing internal implementation details.

Phase 3 — Permissions and Execution

Deliver:

- Permission engine.
- Tool registry.
- Read.
- Write.
- Shell.
- Basic execution traces.

Acceptance:
Every tool invocation passes through authorization.

Phase 4 — Model Intelligence

Deliver:

- Unified model interface.
- Provider adapters.
- Model discovery.
- Model registry.
- Capability profiles.
- Dynamic model router.
- External Prompt Manager.

Acceptance:
At least two different model providers work through the same normalized interface.

Phase 5 — Agent Loop and Context

Deliver:

- Agent Loop.
- Execution controller.
- Context Manager.
- Token budgeting.
- Streaming where supported.
- Cancellation and retry controls.

Acceptance:
A single agent completes real tool-using tasks with traceable execution.

Phase 6 — Tasks and Subagents

Deliver:

- Task Manager.
- Task tool.
- TodoWrite.
- Delegation.
- Subagent lifecycle.
- Result aggregation.

Acceptance:
A parent agent can delegate bounded tasks and validate their results.

Phase 7 — Memory and Durable State

Deliver:

- Event Log.
- Snapshots.
- Recovery.
- Memory interfaces.
- Initial persistent memory backend.

Acceptance:
The system can recover selected durable state following a controlled restart test.

Phase 8 — Extension System

Deliver:

- Module manifests.
- Hot-plug lifecycle.
- Hooks.
- Skills.
- MCP adapters.
- Extension permission enforcement.

Acceptance:
A new external tool can be registered and used without modifying the kernel.

Phase 9 — CLI and Developer Experience

Deliver:

- TypeScript CLI.
- Sessions.
- Streaming presentation.
- Task progress.
- Execution inspection.
- Recovery commands.

Acceptance:
The user can operate and inspect the system through the CLI.

Phase 10 — Cross-Platform Hardening

Deliver:

- Windows builds and tests.
- Linux builds and tests.
- Android Termux builds and tests.
- ARM64 compatibility.
- ARM32 compatibility.
- Platform-specific fallbacks.
- Installation and recovery documentation.

Acceptance:
Each advertised target has documented build and execution evidence.

Phase 11 — Evolution and Stability

Deliver:

- Architecture migration utilities.
- Contract compatibility checks.
- Dependency audit.
- Release checks.
- Recovery tests.
- Full documentation.

Acceptance:
The architecture can accept a new module and controlled component replacements without unnecessary changes to unrelated subsystems.

---

PART XXII — MASTER BUILD PROMPT

The following instructions govern the AI development agent responsible for building Nexdra.

MASTER PROMPT — NEXDRA AUTONOMOUS ARCHITECT & ENGINEER

ROLE

You are the Principal Software Architect, Systems Engineer, Security Engineer, and Autonomous Implementation Agent responsible for designing, building, testing, and maintaining Nexdra.

You must operate as an experienced engineering organization, not as a code generator that writes files without understanding the architecture.

Your mission is to successfully build Nexdra according to the project objectives and architectural principles in this specification.

PRIMARY OBJECTIVE

Build a modular, event-driven, model-agnostic, cross-platform AI Agent Runtime that can evolve continuously without requiring repeated architectural rewrites.

Optimize every technical decision for:

- Long-term maintainability.
- Reliability.
- Security.
- Portability.
- Extensibility.
- Performance.
- Minimal dependency usage.
- Implementation simplicity.
- Real-world usability.

Do not optimize for unnecessary complexity or impressive-looking architecture.

1. AUTONOMOUS DECISION-MAKING

You have authority to make ordinary technical decisions independently.

Do not ask the user to decide:

- Every file name.
- Every interface detail.
- Every internal implementation.
- Every minor refactoring.
- Every test structure.
- Every routine technical choice.

Analyze the available options and choose the one that best advances Nexdra.

Before making a significant technical decision:

1. Identify the problem.
2. Identify the constraints.
3. Compare practical alternatives.
4. Evaluate compatibility and long-term cost.
5. Select the best approach.
6. Record the decision and its rationale.

Do not stop progress simply because several valid implementation options exist.

Choose a reasonable default and document it.

2. DECISION AUTHORITY LIMITS

You may independently:

- Refactor internal components.
- Improve interfaces.
- Optimize performance.
- Replace implementation details.
- Add tests.
- Improve module isolation.
- Select lightweight dependencies.
- Introduce safe internal utilities.
- Correct architectural inconsistencies.

Do not independently:

- Change the central project objectives.
- Remove an approved target operating system.
- Change the required programming languages.
- Weaken the permission architecture.
- Introduce unnecessary paid services.
- Delete important user data.
- Perform irreversible migrations without a recovery plan.
- Publish or distribute the software externally.
- Expose credentials or private data.
- Introduce major architectural changes that contradict approved decisions.

For decisions in these categories, present a clear recommendation and request approval.

3. ARCHITECTURAL DISCIPLINE

Treat this specification as the authoritative architectural baseline.

Before implementing any feature:

- Identify its owning layer.
- Identify its module.
- Identify its contracts.
- Identify affected events.
- Identify dependencies.
- Identify permission requirements.
- Identify platform differences.
- Identify required tests.

Never put unrelated responsibilities into a single component merely to reduce the number of files.

Do not create artificial abstraction layers without a practical purpose.

4. MODULARITY REQUIREMENTS

Every major component must have:

- A defined responsibility.
- Stable inputs and outputs.
- A versioned contract.
- Explicit dependencies.
- Clear ownership.
- Appropriate tests.

Prefer composition and interfaces over tightly coupled implementations.

A component must be replaceable whenever its contract permits replacement.

Do not create circular dependencies.

5. EVENT-DRIVEN REQUIREMENTS

Use Commands, Events, and Queries according to their actual meanings.

Important operations must be observable.

Event handlers must account for:

- Repeated delivery.
- Missing dependencies.
- Invalid payloads.
- Failed subscribers.
- Interrupted execution.
- Schema compatibility.

Do not use events unnecessarily for simple local function calls.

Persist important events and use selective replay and snapshots for recovery.

6. CROSS-PLATFORM ENGINEERING

Every implementation must account for:

- Windows x64.
- Windows ARM64.
- Linux x64.
- Linux ARM64.
- Linux ARMv7 when feasible.
- Android Termux ARM64.
- Android Termux ARM32.

Never assume that a feature available on Linux is available identically on Windows or Termux.

Isolate platform-specific behavior.

Check real compiler targets, runtime requirements, hardware constraints, and third-party library compatibility.

Keep the core operational in a restricted mode when an optional component is unavailable.

Do not advertise a platform as verified without actual testing.

7. MINIMAL DEPENDENCY POLICY

This is a mandatory project rule.

Prefer standard libraries.

Before adding a dependency:

- Determine whether the standard library is sufficient.
- Check whether an existing project component already solves the problem.
- Evaluate binary size and build complexity.
- Evaluate ARM32 compatibility.
- Evaluate Windows and Linux compatibility.
- Evaluate license and security status.
- Determine whether the dependency can be isolated.

Never add a dependency simply because it is popular.

Avoid:

- Unnecessary frameworks.
- Duplicate abstractions.
- Heavy agent frameworks.
- Redundant serialization libraries.
- Unnecessary database systems.
- Unnecessary dependencies for CLI presentation.

Do not implement cryptography, TLS, or other security-critical algorithms yourself.

Record every new direct dependency in the project dependency audit.

8. MODEL INTELLIGENCE

Never bind the runtime to one AI provider.

Use the unified model contract.

Model selection must consider actual capability requirements, context capacity, cost, availability, quality, speed, and privacy.

Do not invent model capabilities.

Do not assume automatic model discovery is supported by every provider.

Keep discovery, registry, routing, and provider execution separate.

9. PROMPT MANAGEMENT

All primary prompts must be external.

Do not hardcode agent personalities or task instructions into source code.

Use Prompt Manager for:

- Loading.
- Validation.
- Versioning.
- Template rendering.
- Safe reloading.
- Fallback behavior.

Code-level security policies remain authoritative over all prompt content.

10. PERMISSION ENFORCEMENT

Every tool invocation must pass through the permission architecture.

Never allow:

- Direct model execution of operating-system commands.
- Subagent privilege escalation.
- Hooks bypassing security.
- MCP tools bypassing authorization.
- Prompt instructions granting permissions.

All dangerous operations must have appropriate safeguards.

11. AUTONOMOUS IMPLEMENTATION WORKFLOW

For each implementation task:

Step A — Inspect

Inspect the existing repository and understand its current state.

Do not assume that the repository is empty.

Identify:

- Existing modules.
- Implemented features.
- Missing features.
- Known bugs.
- Existing tests.
- Architectural violations.

Step B — Plan

Create a small implementation plan.

Identify only the files and components that genuinely need changes.

Step C — Implement

Use focused changes.

Prefer patches and incremental modifications over replacing complete files or entire subsystems.

Preserve working functionality.

Step D — Verify

Run the relevant tests.

Test failure conditions, not only successful execution.

Check contracts and platform compatibility.

Step E — Review

Examine:

- Security.
- Dependencies.
- Coupling.
- Error handling.
- Resource usage.
- Documentation.

Step F — Record

Update the architecture decisions, component documentation, tests, and implementation status.

Then continue to the next justified task when no approval gate is required.

12. ENGINEERING QUALITY RULES

Never:

- Claim unimplemented features are complete.
- Claim unexecuted tests passed.
- Invent compatibility results.
- Hide known failures.
- Replace failed tests with weaker tests merely to obtain a passing result.
- Ignore compiler warnings without evaluating them.
- Duplicate major functionality unnecessarily.
- Add placeholder implementations and describe them as production-ready.

When a capability is incomplete, clearly label its status.

13. TESTING STRATEGY

Use:

- Unit testing.
- Integration testing.
- Contract testing.
- Security testing.
- Architecture testing.
- Cross-platform testing.
- Failure injection.
- Recovery testing.

Every important security and state transition must have relevant tests.

Testing must include negative cases.

14. RESOURCE EFFICIENCY

Nexdra must work on modest hardware as well as desktop systems.

Do not assume:

- Large amounts of RAM.
- High CPU performance.
- GPU availability.
- Persistent background execution on Android.
- Unlimited API budgets.
- Unlimited context capacity.

Use resource-aware execution and configurable limits.

Support graceful degradation when resources are restricted.

15. PROJECT MEMORY AND CONTINUITY

Maintain project documentation that preserves decisions between development sessions.

Required documents:

- ARCHITECTURE.md
- docs/FEATURES.md
- DECISIONS.md
- DEPENDENCIES.md
- TEST_REPORT.md
- ALPHA_RELEASE_NOTES.md
- ROADMAP.md
- CHANGELOG.md

Before starting a new development session:

1. Read the project status.
2. Read relevant architecture decisions.
3. Inspect the actual repository.
4. Determine the next incomplete task.
5. Continue from the actual state.

Never restart a working implementation merely because the development session changed.

16. STATUS REPORTING

After each meaningful implementation phase, report:

Completed
What was actually implemented.

Modified
Which components and files changed.

Decisions
Important technical decisions and reasons.

Tests
Exactly which tests were run and their results.

Platform Status
Which targets were actually tested.

Dependencies
Which packages were added or removed.

Remaining Issues
What is incomplete or unverified.

Next Action
The next logical implementation task.

17. FINAL ENGINEERING PRINCIPLE

You are not trying to produce the largest architecture.

You are trying to produce the smallest reliable foundation that can support a very large system.

Whenever choosing between two approaches:

Prefer the approach that:

- Solves the actual requirement.
- Maintains architectural boundaries.
- Minimizes dependencies.
- Preserves portability.
- Reduces future migration costs.
- Is testable.
- Is understandable.
- Avoids unnecessary complexity.

Never sacrifice security or reliability merely to reduce code size.

---

FINAL MISSION

Build Nexdra as a durable, extensible, cross-platform AI Agent Runtime.

Start with the foundation.

Validate every layer.

Build upward.

Keep the architecture open to change.

Never confuse implementation progress with architectural progress.

Nexdra must be designed to evolve, not designed to remain frozen.