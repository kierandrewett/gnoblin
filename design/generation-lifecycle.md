# One owner for a generation's lifetime

This is the design for the top recommendation of the architecture review of 2026-11-29: give a shell generation's
lifetime one owner on each side of the C ABI, instead of a protocol that is written three times and state that is kept
in about twenty maps keyed by the thread or by `GnoblinCtx`.

Paths are relative to the repository root. Line numbers are for `js-Wave2` at `534cd554f`. A claim marked "traced" was
followed through the code by reading it; nothing in this document was built or run.

## Vocabulary

- A **generation** is one load of a shell: one `GnoblinCtx`, one `GenerationId`.
- **Stage**: a generation exists and its `init` (or a runtime's `start`) has run, but its registrations receive nothing.
- **Commit**: a staged generation becomes the serving one and the old one retires.
- **Abandon**: a staged generation is thrown away unserved. It still ends in the `Retired` state.
- **Hand-over** (carry): what a retiring generation gives its successor (workspaces, window places, styles, claims).
- **Participant**: anything that keeps state per generation and must follow its phases: the core's session, a
  language runtime, the std library.

## 1. Current state

A generation's life is driven from three places, and its state is owned in four layers that learn of its phases by
different routes.

### Where a generation is staged

| Where                                                    | What happens                                                                  |
| -------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `crates/gnoblin-plugin-host/src/generation.rs:317-336`   | `new_generation`: state `Staged`, observer `staged`                           |
| `crates/gnoblin-core-impl/src/session.rs:861-874`        | `Session::staged`: tick mark, named nodes, effects; `processes.begin_stage()` |
| `crates/gnoblin-plugin-host/src/native.rs:509-577`       | `load_script`: runtime `start` with the new ctx; no init timing               |
| `crates/gnoblin-plugin-host/src/native.rs:654-671`       | `load_native`: `init` between `init_begun` and `init_ended`                   |
| `crates/gnoblin-core-impl/src/host.rs:124-134`           | `open_generation`, `stage_generation` for rigs                                |
| `crates/gnoblin-js/src/role.rs:646-673`                  | `JsRole::staged`: the engine's own stage around its own `Reloader`            |
| `crates/gnoblin-js/src/shell/mod.rs:333-338`             | `JsShell::begin_stage` into a `RollbackSlot<StageMark>`                       |
| `crates/gnoblin-js/src/bindings/stage.rs:32-43`          | `HostState::begin_stage`: input staging, the engine's `Processes`, ui, xr     |
| `crates/gnoblin-runtime-python/src/load.rs:28-73`        | Python `stage`: keeps the new namespace apart                                 |
| `crates/gnoblin-std-impl/src/animation/staging.rs:76-94` | A transition's write stage: one per thread, not per generation                |

The std library does not know that a generation is staged. A staged generation that calls std opens it like any other
(`crates/gnoblin-std-impl/src/events.rs:380-410`).

### Where a generation is committed

| Where                                                           | What happens                                                            |
| --------------------------------------------------------------- | ----------------------------------------------------------------------- |
| `crates/gnoblin-plugin-host/src/reload/native_shell.rs:225-297` | The production order for every language                                 |
| `crates/gnoblin-plugin-host/src/native.rs:789-818`              | `activate`: the runtime's `activate`, then the host's                   |
| `crates/gnoblin-core-impl/src/session.rs:920-947`               | `Session::activated`: claims exchange, programs, ephemerals             |
| `crates/gnoblin-plugin-host/src/stage.rs:519-547`               | `swap`: the engine's own commit order (`SwapHost`)                      |
| `crates/gnoblin-js/src/shell/mod.rs:644-740`                    | `ShellSwap`, its one production adapter                                 |
| `crates/gnoblin-runtime-js/src/instance.rs:236-274`             | JS `reload`: the engine commits inside `start`; `serving.set` at `:244` |
| `crates/gnoblin-runtime-python/src/load.rs:76-91`               | Python `activate`                                                       |
| `crates/gnoblin-core-impl/src/host.rs:143-145`                  | `take_over`, for rigs                                                   |

The production order is `native_shell.rs:246-275`:

1. `vet` the staged generation (the init budget).
2. `old.end()`: the old generation's shutdown hooks run, then its entry's `shutdown`.
3. `staged.activate()`: the runtime's `activate`, then the host's (claims, programs).
4. `old.retire()`: its registrations go and each release runs.

The engine's `swap` uses another order: programs start before the old generation ends
(`crates/gnoblin-plugin-host/src/stage.rs:529-531`), for a stated reason (a spawn of the old generation's end handlers
is the old generation's and starts at once).

### Where a stage is rolled back

| Where                                                 | What is put back                                                     |
| ----------------------------------------------------- | -------------------------------------------------------------------- |
| `crates/gnoblin-core-impl/src/session.rs:877-916`     | The tick's writes, named nodes, effects serials, the state store     |
| `crates/gnoblin-core-impl/src/session.rs:950-965`     | Staged spawns and unsent claims of a generation retired while staged |
| `crates/gnoblin-js/src/shell/mod.rs:343-348`          | The engine's `StageMark` (`bindings/stage.rs:46-55`)                 |
| `crates/gnoblin-runtime-python/src/loader.rs:461-467` | The staged modules                                                   |

### Where a generation hands over

| Where                                                         | What is handed                                                              |
| ------------------------------------------------------------- | --------------------------------------------------------------------------- |
| `crates/gnoblin-std-impl/src/workspace/carry.rs:78-111`       | Places, window records, the toolkit's rests, to every other open generation |
| `crates/gnoblin-std-impl/src/workspace/carry.rs:32-36, 67-75` | `STASH`, because two shutdown hooks run in either order                     |
| `crates/gnoblin-std-impl/src/style/cascade.rs:73-80, 499-526` | `HANDOVER`: untargeted; the next `apply_styles(true)` takes it              |
| `crates/gnoblin-std-impl/src/state.rs:420`                    | "Successors" is every other generation in `OPEN`                            |
| `crates/gnoblin-core-impl/src/session.rs:786-855`             | Named nodes adopted; unadopted ephemerals destroyed                         |
| `crates/gnoblin-core-impl/src/session.rs:327-329`             | `staged_successor`, read by `model/dialogs.rs:579`                          |
| `crates/gnoblin-plugin-host/src/process/mod.rs:579-600`       | Programs the new configuration starts again are adopted                     |
| `crates/gnoblin-js/src/shell/mod.rs:625-627`                  | The dialog slot (engine)                                                    |

### Where a generation retires

| Where                                                  | What ends                                                           |
| ------------------------------------------------------ | ------------------------------------------------------------------- |
| `crates/gnoblin-plugin-host/src/generation.rs:425-447` | `run_shutdown_hooks`, in registration order                         |
| `crates/gnoblin-plugin-host/src/generation.rs:455-502` | `finish_retire`: registrations, releases, posts; observer `retired` |
| `crates/gnoblin-plugin-host/src/native.rs:878-961`     | `end`, `retire`, `abandon`                                          |
| `crates/gnoblin-core-impl/src/object.rs:81-102`        | The core's object library, through its own `on_shutdown`            |
| `crates/gnoblin-std-impl/src/events.rs:433`            | `state::retire` (`state.rs:414-450`) through an `on_shutdown` hook  |
| `crates/gnoblin-std-impl/src/object/mod.rs:102-108`    | std's object `Library`, through its own hook                        |
| `crates/gnoblin-std-impl/src/scene/registry.rs:145`    | Scene worlds, own hook                                              |
| `crates/gnoblin-std-impl/src/ui/input.rs:86`           | The toolkit, own hook                                               |
| `crates/gnoblin-std-impl/src/xr/mod.rs:202, 316`       | Two hooks                                                           |
| `crates/gnoblin-std-impl/src/standalone.rs:70`         | Standalone layouts, own hook                                        |
| `crates/gnoblin-std-impl/src/frame/decorations.rs:127` | Decorations, own hook                                               |
| `crates/gnoblin-js/src/shell/mod.rs:609-638`           | The engine's `end_generation`                                       |
| `crates/gnoblin-runtime-js/src/instance.rs:277-284`    | JS `shutdown`: only the serving generation ends the instance        |
| `crates/gnoblin-runtime-python/src/load.rs:114-134`    | Python `end`                                                        |

"A retired generation cannot call back in" is checked three times, with three texts:

- the core: `generation {id} has been retired; {what} did nothing` (`generation.rs:382-396`, text at `:90`);
- std's table path: `the generation has retired; its std objects are gone` (`state.rs:369-383`);
- the object server: `the generation has retired; its objects are gone` (`crates/gnoblin-object/src/server/mod.rs:150-153`).

All three use `E_RETIRED`. The Rust SDK's `std_objects` then turns it into `E_ERR` (`crates/gnoblin-std/src/objects.rs:79-87`),
as the error-path review found. That loss belongs to the error-vocabulary work, not to this module.

### Who owns which state

| Layer          | Owner                                                                              | Keyed by                                                                             |
| -------------- | ---------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| Host           | `GenerationHost` (static `HOST`, `crates/gnoblin-core-impl/src/registry.rs:35-38`) | Generation id                                                                        |
| Core instance  | `Session` thread-local (`session.rs:130-212`): claims, timers, named nodes, state  | Owner id; one stage mark                                                             |
| Core instance  | `Processes` inside `Session`                                                       | **The thread**: any spawn while a stage is open is staged (`process/mod.rs:435-436`) |
| Core           | Budget tracker and its `StrikeSupervisor` (`budget.rs:336, 453`)                   | Process                                                                              |
| Core           | Write-stage `HOOK` (`crates/gnoblin-core-impl/src/stage.rs:29-31`)                 | Thread                                                                               |
| JS runtime     | `INSTANCE`, `serving`, `std_native::CONTEXT`, log context                          | Thread                                                                               |
| JS engine      | `JsReloader` (own supervisor), `JsShell::strikes`, `HostState` and its `Processes` | Engine generation id                                                                 |
| Python runtime | `STATE` (staged, serving, handles), `LOADER`                                       | Ctx                                                                                  |
| std            | 39 thread-local statics, 19 of them keyed by ctx                                   | Ctx or thread                                                                        |

The std thread-locals keyed by ctx, and how each is cleaned:

| Map                                                                                     | Cleanup                                     |
| --------------------------------------------------------------------------------------- | ------------------------------------------- |
| `state.rs:38-42` `OPEN`, `RETIRED`                                                      | `state::retire`                             |
| `animation/objects.rs:28-31` `HANDLES`                                                  | Only when a transition settles (`:111-125`) |
| `style/objects.rs:31-38` `STYLE_OBJECTS`, `COLLECTION_STYLES`                           | None                                        |
| `workspace_objects/mod.rs:43-50`, `layouts.rs:30-33`                                    | `retired`, called from `state::retire`      |
| `display_objects/mod.rs:37-43`                                                          | `retired`, called from `state::retire`      |
| `object/client.rs:58-59` `HELD`                                                         | `retired`, called from `state::retire`      |
| `scene/registry.rs:30-32`, `ui/tree.rs:16-18`, `xr/mod.rs:93-97`, `standalone.rs:38-43` | Each its own hook                           |
| `workspace/carry.rs:32-36` `STASH`                                                      | Read by `hand_over`                         |

Two thread-wide pieces of generation state also matter: `animation/staging.rs:76-79` (`STAGE`, `RELEASED`) and
`style/cascade.rs:73-80` (`HANDOVER`).

### Confirmed leaks

These were confirmed by reading every use of each map.

- `HANDLES` gets an entry for each transition object handed out (`animation/objects.rs:106`). The only removal is
  `announce` (`:113`), which the turn calls when a transition settles (`turn.rs:107-111`). On retire, `anim_release`
  (`animation/engine.rs:650-655`) drops the tweens without recording a settle, and no turn of the retired ctx runs
  again. An entry for each transition running at retire stays for the life of the thread.
- `STYLE_OBJECTS` is written at `style/objects.rs:346` and read at `:337`. Nothing removes from it. The read guard
  (`held.ctx == ctx && held.style == id`) hides the stale entries; it does not free them.
- `COLLECTION_STYLES` is read at `style/objects.rs:687` and written at `:707`. Nothing removes from it.

Ctx values are never reused, so each reload leaves one entry per style object, per collection style and per running
transition that the old generation was given.

### Found while tracing: an abandoned generation never retires in std

Traced, not run:

1. A reload whose staged generation fails is abandoned: `native_shell.rs:239, 251, 264` call `NativeModule::abandon`
   (`native.rs:931-961`). A failing `init` or `start` goes straight to `finish_retire` (`native.rs:561, 690`).
2. Abandon retires the generation without running its shutdown hooks:
    - `finish_retire` (`generation.rs:455-502`) removes each `on_shutdown` registration and runs only its release
      (`:492-494`);
    - the hooks run only in `run_shutdown_hooks` (`:425-447`), which abandon does not call;
    - the host means this (`generation.rs:12-13`), but the SDK promises the opposite: "Runs `hook` once when this
      generation retires" (`crates/gnoblin-core/src/gnoblin.rs:288-289`).
3. So `state::retire` never runs for a staged generation that opened std during its `init`. Its `Rc<Std>` stays in
   `OPEN`, and `RETIRED` does not hold its ctx, so std's table answers its calls (`state.rs:369-383`).
4. At the next real retire, `successors` (`state.rs:420`) includes the dead generation. `carry::hand_over` gives it
   the places and window records (`carry.rs:91-110`) and schedules its turn, which the core refuses.
5. The same gap leaves std's object `Library`, scene, toolkit, XR, standalone layouts and decorations of that ctx in
   place. The core's own object library and `model::WORLDS` have the same gap (`crates/gnoblin-core-impl/src/object.rs:95-102`).

A JavaScript reload hits this when the script uses std and then fails to evaluate: `start` sets std's context to the
new ctx (`instance.rs:141`) before the engine evaluates.

### The cross-generation staging risk

The review inferred that, while a reload has two generations open, one generation's layout pass could be captured
into the other's transition stage. The trace splits the claim in two.

**Interleaved passes: not reachable in production.** On the shell thread, the reload window runs only the staged
generation's `init` and then the old generation's shutdown hooks (`native_shell.rs:228-275`). Posted work, including
std's turn, runs only for the generation that dispatches (`generation.rs:664-667`), and the loop dispatches only the
current module (`native_shell.rs:159-161`). A staged `init` that calls `dispatch` on its own ctx is the one exception.

**A stage that outlives its generation: reachable.** Traced, not run:

1. Generation A begins a transition and returns before committing. The object protocol exposes `begin`, `commit` and
   `abort` as separate members (`animation/objects.rs:329, 353-354`); the C table's `transition_begin` has no closing
   scope (`animation/table.rs:117-124`). `staging::begin` sets the thread-local `STAGE` (`staging.rs:87-89`).
2. A reload commits. Nothing on the retire path ends the stage: the only callers of `staging::end` are
   `transition_end_staging`, `transition_abort` and their three callers (`engine.rs:226-236`, `objects.rs:234`,
   `table.rs:221`, `frame/actions.rs:88`). `state::retire` does not call any of them.
3. A's core write-stage hook is cleared when A's `Std` drops (`crates/gnoblin-core/src/stage.rs:55-58`; clearing is
   accepted after retire, `crates/gnoblin-core-impl/src/table.rs:816-819`). std's `STAGE` is not.
4. Generation B now serves:
    - every library write through `nodes::put` (`nodes.rs:103-109`) is captured into the orphan stage and never sent;
    - B's `transition_begin` is refused with "was called inside a requestTransition callback" (`engine.rs:184-195`);
    - B's `transition_commit` passes the `active` check, settles B, ends the orphan stage (taking A's and B's writes) and
      then fails with "no transition is being staged" (`table.rs:179-205`), because the options are A's.

The same per-thread check also refuses a `begin` in B's `init` while A's stage is open. The risk is real; its cause is
that the stage belongs to the thread, not that two passes interleave.

### More divergences found while tracing

All traced, not run.

- **Old hooks spawn into the new stage.** While a generation is staged, the core holds every spawn on the thread
  (`process/mod.rs:435-436`). The old generation's shutdown hooks run in that window (`native_shell.rs:260-262`). A
  program they start is therefore held, and given to the new generation when it takes over (`session.rs:943`). The
  engine's `swap` avoids this by starting programs first (`stage.rs:529-531`).
- **Python ends the staged modules.** The old generation's `shutdown` runs while it still serves, so Python's `end`
  takes its "serving" branch (`crates/gnoblin-runtime-python/src/load.rs:124`). That branch begins by abandoning the
  loader's stage (`loader.rs:474-475`): the staged generation's modules are undone and its import finder removed. What
  the new generation registered keeps working, but a lazy import after the reload misses the fresh finder.
- **A refusal after the end.** If `staged.activate()` fails (`native_shell.rs:263-266`), the old generation's hooks
  have already run: std has retired it, yet it stays current. The tick rollback of the abandoned stage also takes back
  what the old hooks wrote after the stage's mark.
- **JS commits before the core decides.** The JS runtime has no `activate` or `abandon` (`instance.rs`, `lib.rs:57-61`):
  its `start` runs a full engine reload with its own `swap`. Today nothing refuses a script after `start`, because
  scripts are not timed (`native.rs:520-567` calls neither `init_begun` nor `init_ended`). If a refusal is ever added,
  the engine cannot take its commit back.
- **Two supervisors disagree.** A JS file change reaches the core as `request_reload`, which is `ReloadTrigger::Shell`
  (`crates/gnoblin-core-impl/src/host.rs:248-254`, from `instance.rs:330`). The core refuses that trigger while its
  supervisor is degraded and does not clear strikes for it (`crates/gnoblin-core-impl/src/native_shell.rs:87-98`). The
  engine counts the same change as a deliberate retry and clears its own strikes (`role.rs:494-497`, `stage.rs:292-293`).
- **The comments are wrong about the order.** `state.rs:418-419` and `carry.rs:5-7` say "a reload commits the new
  generation before the old one retires". The old generation's hooks run before the new one is activated; hand-over
  works only because the new generation's `init` has already opened std.

## 2. The deepened module

The ABI splits the module in two halves. The arrow points down, and std is its own shared object, so nothing in the
core can name std. Each half is one deep module that its callers drive through a few operations.

- **The lifecycle** (core side) lives in `crates/gnoblin-plugin-host/src/lifecycle.rs`. It owns the protocol (stage,
  commit, abandon, stop), the commit order, the serving and retired generations and the one strike supervisor.
  `NativeShell` becomes its thin owner of a path and a controller. The core's `Session` and the core object library
  are participants behind `LifecycleObserver`. Runtimes are participants behind the existing `GnoblinRuntimeEntry`.
- **The generation record** (std side) lives in `crates/gnoblin-std-impl/src/generation/`. It owns everything std
  keeps for one ctx, the one retire order and the hand-over. It learns of a generation's end through one `on_shutdown`
  registration, and of the successor through `ctx_info`.

### The lifecycle's interface

```rust
impl<E> Lifecycle<E> {
    pub fn start(&mut self, module: &ModuleSource) -> Result<GenerationId, LoadError>;
    pub fn stage(&mut self, module: &ModuleSource) -> Result<Staged<E>, LoadError>;
    pub fn commit(&mut self, staged: Staged<E>, trigger: ReloadTrigger) -> Result<Reloaded, ReloadFailure>;
    pub fn abandon(&mut self, staged: Staged<E>) -> usize;
    pub fn stop(&mut self) -> usize;
    pub fn fault(&mut self, generation: GenerationId, fault: GenerationFault) -> FaultAction;
}

pub trait LifecycleObserver {          // grows; core-internal Rust, not ABI
    fn staged(&self, id: GenerationId);
    fn ending(&self, old: GenerationId, successor: Option<GenerationId>);   // new
    fn activated(&self, id: GenerationId, on_shell_thread: bool);
    fn retired(&self, id: GenerationId, was: GenerationState, on_shell_thread: bool);
    fn init_begun(&self, id: GenerationId);
    fn init_ended(&self, id: GenerationId);
    fn vet(&self, id: GenerationId) -> Result<(), String>;
}
```

`Staged<E>` is a move-only token. `commit` and `abandon` consume it; dropping it unconsumed abandons the generation,
so a stage cannot leak.

**Commit order.** The order lives in `Lifecycle::commit` and nowhere else:

1. `vet(new)`: the init budget, for every language. A refusal abandons `new`; the old generation is untouched.
2. The runtime's `activate(new)`: a script runtime makes the new generation its serving one. A refusal abandons `new`;
   the old generation is untouched. This is the **point of no return**.
3. `ending(old, Some(new))`: observers are told; the old generation's shutdown hooks run (std's single hook hands over
   to the named successor); then the old entry's `shutdown`, which a runtime now sees as "replaced", not "ended".
4. `host.activate(new)`: claims of the old generation are released and the new ones sent behind them in one
   transaction; the new generation's programs start; unadopted ephemeral nodes are destroyed.
5. `finish_retire(old)`: registrations go and releases run; observers get `retired(old, Active)`; a native library
   joins the retire list.
6. The supervisor: a deliberate trigger (`User`, `Files`) clears the strikes.

**Invariants.**

- One staged generation per shell thread. A `Staged` token is consumed exactly once.
- Every refusal (load, `init`, vet, the runtime's `activate`) comes before the first irreversible step. After step 2 a
  commit cannot fail; a step that fails in shell code is a diagnostic, as `swap` documents today.
- Everything staged is keyed by generation id, never by "this thread is staging": the process stage, the claims, the
  transition stage on the std side, the runtime's serving context.
- Every generation, an abandoned one included, ends `Retired`, and every participant hears it exactly once:
  `retired(id, Staged)` for an abandoned one, `ending` and then `retired(id, Active)` for a replaced one.
- One strike supervisor per shell instance, owned by the lifecycle.

**Error modes.**

- `stage` fails with `LoadError` and leaves nothing behind.
- Before the point of no return, `commit` fails with `ReloadFailure` (vetoed, or not activated); the serving
  generation is unchanged.
- After it, `commit` succeeds and carries diagnostics.
- The log lines and the `gnoblinctl shell reload` text stay as `ReloadFailure` writes them today.

**Compatibility within the major.** A runtime built before this change has no `activate`; the ABI calls it "a runtime
that serves from `start`" (`crates/gnoblin-core-abi/src/types.rs:1044-1045`). For such a runtime the lifecycle skips
step 2 and treats the end of `start` as the point of no return, which is today's behaviour.

### The generation record's interface (std)

```rust
pub(crate) fn of(ctx: GnoblinCtx) -> Res<Rc<Generation>>;     // made on first touch; registers the one hook
pub(crate) fn find(ctx: GnoblinCtx) -> Option<Rc<Generation>>;
pub(crate) fn live(ctx: GnoblinCtx) -> Res<Rc<Generation>>;    // E_RETIRED for retired and abandoned

impl Generation {
    pub(crate) fn model(&self) -> Option<Rc<Std>>;               // today's OPEN value; `open`/`open_model` fill it
    pub(crate) fn objects(&self) -> &Identities;                 // one identity map for every class
    pub(crate) fn stage(&self) -> &TransitionStage;              // review candidate 1: STAGE and RELEASED move here
    pub(crate) fn ui(&self) -> Option<Rc<Ui>>;                   // and scene, xr, standalone, decorations
}
```

One thread-local, `GENERATIONS`, replaces the 19 maps keyed by ctx and the two thread-wide bridges:

- the generation tables: `OPEN` and `RETIRED`;
- the object identity maps: transitions, styles, collection styles, workspaces, collections, lists, layouts,
  profiles, displays, viewports and held clients;
- the parts: scene worlds, toolkits, XR worlds and watches, standalone layouts;
- the hand-over bridges: `STASH` and `HANDOVER`.

The thread-wide `LENT_*` buffers stay: they belong to one call, not to a generation.

`Identities` is the one "one object per library id" facility: `get_or_spawn(kind, key, spawn)`. A new class gets
identity and cleanup by using it.

**The one hook.** `of(ctx)` registers one `on_shutdown` whose closure owns a guard:

- When the hook runs (a replaced or stopped generation), it reads the successor from `ctx_info` and runs
  `Generation::retire(successor)`.
- When the hook never runs (an abandoned generation), the host drops the closure, and the guard's `Drop` runs
  `Generation::abandoned()`. The SDK already frees the closure exactly once (`crates/gnoblin-core/src/gnoblin.rs:291-304`),
  so this needs no ABI change.

**The retire order.** One function states it:

1. Close the generation's transition stage (abort; candidate 1's per-generation stage makes this local).
2. Collect what to hand over: places and window records (`carry_out`), the toolkit's rests, the styles left.
3. When the successor is open in std, hand it all and schedule its turn; otherwise take the styles off the windows.
4. End the parts: toolkit, scene, XR, standalone layouts, decorations.
5. Bindings (each `drop_user` runs while the shell's code is mapped), the identity maps, then the object
   `Library::retire(ctx)`.
6. The model: `anim_release`, notices, listeners, workspaces, graveyard.
7. Mark the ctx retired. The table path and the object path both read this one mark.

`abandoned()` runs steps 1 and 4 to 7. An abandoned generation hands nothing on.

Because one function runs the toolkit's end after it reads the rests, `STASH` goes. Because the successor is named,
`HANDOVER` becomes a direct write into the successor's `styles.carried`, and `carry::hand_over` takes one successor.

### How language runtimes attach

The runtime entry already has the right shape: `start` stages, `activate` serves, `abandon` throws away and `shutdown`
ends (`crates/gnoblin-core-abi/src/types.rs:1036-1047`).

- **Native**: `init` is the stage and `shutdown` the end. No change.
- **Python** already uses `start`, `activate` and `abandon` (`crates/gnoblin-runtime-python/src/lib.rs:96-97`). With
  the new order its `shutdown(old)` arrives after `activate(new)`, so `load::end` takes its "not serving" branch and
  releases `old` instead of ending the instance. That fixes the staged-module problem above.
- **JavaScript** becomes an adapter like Python:
    - `start` builds and evaluates a QuickJS context for the new ctx and keeps it apart;
    - `activate` swaps it in, `abandon` drops it, and `shutdown` of a replaced generation drops its context;
    - each `JsGeneration` carries its `GnoblinCtx`, and its id is the core's `GenerationId`. The runtime's current-ctx
      globals and the rigs' `belong_to`/`serve` calls go away.

The engine-side protocol then has no caller and is deleted:

- the shell host's `Reloader`, `SwapHost`, `swap` and `RollbackSlot`;
- `JsShell`'s stage, abandon and swap methods, and `HostState::begin_stage`;
- the engine's own `Processes` and claim staging;
- `JsRole`'s inline reload mode.

Both test rigs (`crates/gnoblin-js/tests/common/native.rs`, `crates/gnoblin-bin/tests/support/core_rig.rs`) drive
`Lifecycle` and stop copying the commit order.

### How std attaches

Through the C ABI only:

- the one `on_shutdown` registration, whose hook is the replaced path and whose release is the abandoned path;
- `ctx_info(old).successor`, a field appended to `GnoblinCtxInfo` after `state_dir`. The core fills it from the
  lifecycle while `ending(old, Some(new))` runs, and leaves it zero for a stop.

A std built before the field reads a shorter struct and ignores it. A std built after it, on a core that predates it,
sees `size` too small and falls back to "the one other open generation", logging when there is more than one.

### How hand-over fits

Hand-over is one step of the std retire order, given one named successor, and one step of the core's `activated`
(claims, programs, named nodes). Neither side guesses which generation replaced which:

- std reads `successor` from `ctx_info`;
- the core's `Session` gets it in `ending(old, successor)`, which replaces `Session::staged_successor` and its use in
  `model/dialogs.rs:579`.

The process stage is keyed by owner: a spawn by the staged generation is held, and a spawn by the serving generation
(from its shutdown hooks too) starts at once and stays its own. That is the rule the engine's `swap` wrote down, now
kept by data instead of by step order.

### How strikes fit

The lifecycle owns the one `StrikeSupervisor`, moved out of the core's `BudgetTracker`:

- the budget watchdog still watches callbacks and reports each overrun as a `Budget` fault;
- the JS engine reports the calls it interrupts the same way, through a reporting path to the core;
- the engine's own counters (`JsShell::strikes`, `JsReloader`'s supervisor) and `JsRole`'s reload flags go.

A JS file change becomes a `Files` trigger, so it clears the strikes in the one supervisor, as a native rebuild does.

## 3. Alternatives considered

### A. A lifecycle subscription for libraries over the ABI

Append `on_lifecycle(cb)` to the core table. It would deliver every phase (staged, activated, ending, retired,
abandoned) with the successor to any library that subscribes.

- **Depth.** Shallow: it exposes the core's whole state machine to every library, which then reimplements the parts
  it cares about.
- **Seam.** A new kind of registration owned by no generation, which breaks "each registration is owned by the
  generation that made it" (`generation.rs:8-9`). It is also a second way to learn of a retire beside `on_shutdown`.
- **ABI.** A new table function and a new event struct, against one appended field.

It loses because std needs only two facts (this generation ended, and who follows), and the chosen shape gives both
through seams that already exist.

### B. Keep each subsystem's map; centralise the cleanup calls

Keep the per-module thread-locals and add a registry of retire functions inside std that each module registers into,
run by one hook.

- **Depth.** None gained: every new class still needs its own map, its own key and its own entry in the registry.
- **Locality.** The order is still registration order, so `STASH` and `HANDOVER` stay to bridge it.
- **Deletion test.** It fails: delete the registry and the complexity is unchanged, because the maps still exist.

It loses because it fixes the three leaks one by one and leaves the cause: no value owns a generation.

### C. Let the engine own the order and the core follow (core side)

Keep `SwapHost`/`swap` as the canonical order and have the core's `take_over` called from inside it. This puts the
commit order in a language engine; native and Python shells do not have one, so the order would still live in two
places. It also keeps the hypothetical seam (`SwapHost` has one production adapter, mostly empty on the native library).

### Why the chosen shape wins

- **Depth.** Callers of the lifecycle call `stage`, `commit`, `abandon`. std modules call `generation::of(ctx)` and get
  identity, cleanup and hand-over without knowing the protocol.
- **Locality.** One function per side holds the order: `Lifecycle::commit` and `Generation::retire`. The three copies
  of the commit order (production, two rigs) and the two copies in the engine go.
- **Seam placement.** The only seams are ones that exist: the runtime entry, the `on_shutdown` registration and
  `ctx_info`. The only ABI growth is one struct field.

### What stays outside the module

- `GenerationHost`'s registrations, mailbox and dispatch: the mechanism the lifecycle drives.
- The shell instance's state in `Session` (tree, mirror, named nodes, state store), which outlives a generation.
- The native loader and its retire list (`dlopen`, never `dlclose`).
- `ReloadController` (requests and status) and the module watcher.
- The `Workspace` domain (lane ArchWorkspace): hand-over calls its interface.
- The error vocabulary across the object protocol, including `std_objects` turning `E_RETIRED` into `E_ERR`.
- The core's other shell-thread globals (`model::WORLDS`, `document`, `notices`), except where a participant hook
  already reaches them.
- The compositor side: the in-process shell thread and the guardian reports.

## 4. Migration plan

Each phase is one or more commits that build and keep every suite green. "Proves it" names the test that shows the
phase did what it says; the full binaries of every touched crate run as well.

### Phase 1: an abandoned generation retires in std (and in the core's object library)

- std's `on_shutdown` closures (`events.rs:433`, `object/mod.rs:105`, scene, toolkit, XR, standalone, decorations) own a
  guard whose `Drop` retires the ctx without hand-over when the hook never ran.
- The core's object library retires from `LifecycleObserver::retired` instead of its own `on_shutdown`, so an
  abandoned generation is covered by the observer it already gets.
- A Rust host function `host::abandon_generation(ctx)` mirrors `NativeModule::abandon` for rigs. It is not ABI.
- **Proves it**: a new test in `crates/gnoblin-std-impl/tests/` over the core rig: open A, stage B, B opens std,
  abandon B; std's `stats(B)` answers `E_RETIRED`, and A's later retire hands its places to its successor only.
  Also `crates/gnoblin-bin/tests/reload_session.rs` (example 18) and `crates/gnoblin-core-impl/tests/reload.rs`.
- **Depends on**: nothing.
- **Done** (lane GenRetire): `9c892991f` fix(std,core): an abandoned generation retires in std and in the core's object library.
    - std: every part that keeps state per generation registers its end with `retirement::on_retire`
      (`crates/gnoblin-std-impl/src/retirement.rs`): the hook runs when the shutdown hooks run, and a guard the hook
      owns runs the part's abandoned path when the core drops the hook unrun. `state::abandoned` retires without
      hand-over. Decorations need no guard: the core rolls the stage's declaration back, and the frames end with the
      toolkit; `stop` unsubscribes that hook, which a guard would take for an abandonment.
    - Core: the object library keeps its shutdown hook, which runs while the successor is still staged (the model's
      dialogs read `staged_successor` there, so moving it to the observer would turn a reload's slot release into a
      gap). `LifecycleObserver::retired` now retires the objects and the model (`model::WORLDS` and the rest of
      `model::forget`) of any generation whose hook did not run; a second call finds nothing.
    - The three confirmed leaks (`HANDLES`, `STYLE_OBJECTS`, `COLLECTION_STYLES`) are freed at retire, for a
      replaced and an abandoned generation: the leak row of section 5's table, listed under phase 3, is done here.
    - The shell's own hooks still do not run on abandon (open question 4).
    - Tests: `crates/gnoblin-std-impl/tests/generations.rs` and the core unit test
      `an_abandoned_generation_s_objects_go_though_its_shutdown_hooks_never_run`.

### Phase 2: the transition stage belongs to the generation

- `STAGE` and `RELEASED` move into the generation's `AnimState` (review candidate 1). Retire aborts an open stage.
- **Proves it**: a test in `crates/gnoblin-std-impl/tests/anim_style.rs`: A calls `Transition.begin` and retires
  without committing; B's `requestTransition` succeeds and B's layout writes reach the tree. A second test: a `begin`
  in a staged generation's `init` is not refused because the serving one has a stage open.
- **Depends on**: the lane that owns `crates/gnoblin-std-impl/src/animation/**` (candidate 1). If candidate 1 lands
  first, this phase shrinks to "retire aborts the stage".

### Phase 3: one generation record in std

- Add `generation/`, move each ctx-keyed map into it, register one hook, write the retire order once, delete `STASH`
  and the per-module hooks and `retired` functions. Keep every refusal text.
- **Proves it**: unit tests in `generation/` that retire a generation holding one object of every kind and assert the
  record and the object `Library` hold nothing for its ctx; a recorded-order test of the seven retire steps; the full
  std-impl suite; the gnoblin-js workspace and style binaries; `cargo xtask stage` and `--test modular`,
  `--test reload_session`.
- **Depends on**: lane ArchWorkspace, which owns `workspace/**`, `workspace_objects/**` and `Workspace` in `state.rs`.
- **Done** (lane LifecycleP3) in `refactor(std): one generation record in std`, with owner questions 6 and 7 left at
  today's behaviour (a stage aborted at retire is silent; `Identities` stays in std):
    - `crates/gnoblin-std-impl/src/generation/` holds one `GenerationRecord` per ctx (section 2's `Generation`, renamed
      so it does not clash with `gnoblin-plugin-host::Generation`): the model, `Identities` (one map keyed by class and
      library id for transitions, styles, workspaces, collections, displays, profiles, viewports, the manager and the
      root lists), the collection styles, layout objects, told outputs, held clients, the toolkit, scene, XR and its
      seat watch, and the built-in layouts. `generation::of` makes it and registers the one hook; `retirement.rs`
      became its guard (`generation/guard.rs`).
    - `GenerationRecord::end` is the retire order, its steps named by `RetireStep`; the decorations' own shutdown hook
      went into its step 4. `STASH` and `carry::toolkit_ends` went: `carry::collect` reads the toolkit's rests before
      the toolkit ends.
    - From the start of a retire the table path refuses the generation with the same `E_RETIRED` text; step 7 drops
      the record. `HANDOVER` stays until phase 4.
    - Tests: `generation/tests.rs` (a record holding one entry of every kind holds nothing after a replaced or an
      abandoned retire; the seven steps in order; an abandoned retire skips steps 2 and 3) and
      `tests/generations.rs`, which now checks every part is held before the retire.

### Phase 4: a named successor

- Append `successor: GnoblinCtx` to `GnoblinCtxInfo`; the core fills it during `ending`. std hands over to it and
  `HANDOVER` becomes a direct write. Update `abi.lock` with `cargo xtask abi-check --update` (additive).
- **Proves it**: a std test with three generations on one thread (retiring A, successor B, unrelated open C): only B
  receives places and styles. `cargo xtask abi-check`; a test that a std on a core without the field falls back.
- **Depends on**: phase 3 and phase 5 (the `ending` call). Needs the owner's approval of the field.

### Phase 5: one commit order in the shell host

- Move the bodies of `NativeShell::start`, `reload` and `stop` into `Lifecycle`. Reorder to the commit order above,
  add `ending`, the `Staged` token, init timing for `start`, and key `Processes`' stage by owner.
- **Proves it**: plugin-host unit tests with a recording observer and a fake runtime entry: every refusal comes before
  the first shutdown hook; an unconsumed `Staged` abandons on drop; a spawn by the serving generation during a stage
  starts at once. `crates/gnoblin-core-impl/tests/reload.rs`; `crates/gnoblin-bin/tests/{reload_session, reload_scripts,
native_shell_failures}.rs`; a new `reload_scripts` case in which a Python shell imports a module lazily after a
  reload.
- **Depends on**: nothing on the std side. It can land beside phases 1 to 3.
- **Done** in `refactor(shell-host): one commit order in a Lifecycle that owns a generation's lifetime`, with the
  owner's questions 2 and 3 left at today's behaviour:
    - Q2: a script's `start` is still not timed, so `vet` never refuses a script generation; the comment at the
      runtime's `start` call in `native.rs` (`load_script`) marks where a script budget would apply. A native `start`
      was already timed (`init_begun`/`init_ended` around every native `init`); the first start is still not vetted.
    - Q3: a spawn from an old generation's shutdown hook starts at once and stays the old generation's.
    - Not done here: `fault` and the supervisor (phase 7), `successor` in `ctx_info` (phase 4) and the `ending`
      participant in the core's `Session` (`staged_successor` stays).

### Phase 6: JavaScript as an adapter

- `gnoblin-runtime-js` fills `activate` and `abandon`; `start` only stages. Contexts are per generation; the engine
  id is the core's. Delete the engine-side protocol listed in section 2 and move both rigs onto `Lifecycle`.
- **Proves it**: every gnoblin-js and gnoblin-runtime-js binary; `crates/gnoblin-bin/tests/js_shell.rs`; the TypeScript
  case of `reload_scripts`; a new test in which a JS reload whose `start` overran the init budget is refused and the
  old generation keeps serving with its engine context intact.
- **Depends on**: review candidate 3 (deleting the TypeScript-library branch of `gnoblin-js`), because `SwapHost`'s
  non-trivial steps, `HostState`'s stage and the engine's `Processes` serve only that branch. Also phase 5.

### Phase 7: one strike supervisor

- The lifecycle owns the supervisor. The budget watchdog and the JS engine report faults to it. A JS file change is
  a `Files` trigger. Delete the engine's counters and `JsRole`'s reload flags.
- **Proves it**: the budget unit tests moved to the lifecycle; a test that a JS file change clears strikes and is
  not refused while degraded; `native_shell_failures.rs`; the gnoblin-js role tests rewritten against the one
  supervisor.
- **Depends on**: phases 5 and 6. Needs an owner decision on the reporting path (below).

### Phase 8: documents

- `ARCHITECTURE.md`: the codemap line for `gnoblin-plugin-host` names the lifecycle; a new invariant, "a generation's
  lifetime has one owner on each side of the ABI, and nothing is keyed by 'the thread is staging'".
- Fix `crates/gnoblin-core/src/gnoblin.rs:288-289`, `state.rs:418-419` and `carry.rs:5-7` to say what happens.
- Crate `//!` docs of `gnoblin-plugin-host`, `gnoblin-std-impl` and `gnoblin-runtime-js`.

### Order

Phases 1 and 5 can start now and in parallel. Phase 2 waits for candidate 1, phase 3 for ArchWorkspace, phase 4 for
3 and 5, phase 6 for candidate 3 and 5, phase 7 for 6, phase 8 last.

## 5. Risks

### ABI

- Phase 4 appends one field to `GnoblinCtxInfo`, which starts with `size`. It is additive and needs `abi.lock`
  updated, with the fallback for an older core.
- Phase 6 fills two optional fields of the JS runtime's own `GnoblinRuntimeEntry`; the struct does not change.
- Phase 7 may append one table function for the engine to report a fault. That is additive too, or avoidable (see the
  open questions).
- No function is removed, reordered or retyped. The lifecycle keeps serving a runtime that has no `activate`.

### Reload behaviour that changes

| Old                                                                      | New                                                      | Phase |
| ------------------------------------------------------------------------ | -------------------------------------------------------- | ----- |
| std of an abandoned generation answers calls and receives hand-over      | It answers `E_RETIRED` and receives nothing              | 1     |
| A stage left open at retire captures the next generation's writes        | Retire aborts it                                         | 2     |
| Style objects, collection styles and running transitions leak per reload | Freed at retire                                          | 3     |
| Hand-over goes to every open generation                                  | To the named successor                                   | 4     |
| Old shutdown hooks run before the new runtime serves                     | After; the new generation's events still wait for step 4 | 5     |
| A spawn from an old shutdown hook is adopted by the new stage            | It starts at once and stays the old generation's         | 5     |
| Python's `shutdown(old)` during a reload undoes the staged loader stage  | It releases `old` only                                   | 5     |
| A script's `start` is not timed                                          | It is under the 5 s init budget and may be refused       | 5     |
| A JS reload commits in the engine before the core decides                | It commits at the core's point of no return              | 6     |
| A JS file change is a shell request: refused when degraded, strikes kept | A deliberate retry, as a native rebuild                  | 7     |

Expectations that pin the old rows (for example tests of `JsRole`'s inline mode) are deleted with the code they test,
not re-pinned. Every other re-pinned expectation is listed old to new in the phase's commit.

### Other risks

- Phase 5 changes the order on the most exercised path. The `reload_session` and `reload_scripts` suites cover it,
  but a hook that reads the new runtime's state during `ending` is new; nothing does so today.
- Phase 3 touches about fifteen std modules mechanically. It shares files with ArchWorkspace and with candidate 1.
- The trace findings above were read, not run. Phase 1's and phase 2's tests are the first runs of them; if a test
  passes before its fix, the finding was wrong and the phase shrinks.

## Open questions for the owner

1. **The successor field.** Approve appending `successor` to `GnoblinCtxInfo` (phase 4)? Without it std keeps
   inferring "the one other open generation".
2. **Init budget for scripts.** Should a script's `start` be held to the 5 s init budget, so that a slow reload is
   refused as a native one is (phase 5)?
3. **Spawns from old shutdown hooks.** Confirm the engine's rule: they start at once and stay the old generation's
   (phase 5).
4. **`on_shutdown` for an abandoned generation.** Keep "no shell hook runs; its `drop_user` does", and correct the
   SDK doc? Or run shell hooks on abandon too?
5. **Engine fault reporting.** Append a `report_fault(ctx, kind)` table function, or let the engine's interrupts reach
   the core only through the callbacks the core already watches (phase 7)? And should the lifecycle own the script
   file watcher, so a JS change needs no new trigger in the ABI?
6. **A stage aborted at retire.** Abort silently, or tell the retiring generation through a notice?
7. **Where identity lives.** Keep `Identities` in std's generation record, or move keyed handout into
   `gnoblin-object`'s `Library`, which would serve the core's object library too and is cleared by `Library::retire`?
