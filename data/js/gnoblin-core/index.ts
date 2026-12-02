// The `gnoblin` package entry: the machinery a shell stands on, with no desktop policy in it. It exports the
// object model (clients, outputs, collections, listeners), the input contexts and binding classes, the host calls
// (`process`, `session`, timers), the dialogs, idle and authentication services, and the types between them. A shell
// is complete on these alone; workspaces, layouts, animation, styling and the rest are `gnoblin/std`.
// The runtime objects (`gnoblin`, `Client`, `Collection`, ...) come from `gnoblin/host`, which the shell appends
// to this module when it embeds it. A module that only needs the shapes imports them from here without a host.

export type { Query, Rect } from "gnoblin/types";
export type { Rect as BindingRect } from "gnoblin/bindings/types";
export {
    Binding,
    BindingCollection,
    BindingConflictError,
    checkTrigger,
    DragBinding,
    GestureBinding,
    KeyBinding,
    PointerBinding,
    PointerDragBinding,
    resolveTriggers,
} from "gnoblin/bindings/binding";
export { claimOf } from "gnoblin/bindings/claim";
export { parseTrigger, TriggerError } from "gnoblin/bindings/trigger";
export type { BindingWatcher, KeyBindingOptions, PointerDragBindingOptions } from "gnoblin/bindings/binding";
export type { TriggerClaim } from "gnoblin/bindings/claim";
export type {
    ControllerButton,
    ControllerTriggerParts,
    GestureTrigger,
    GestureTriggerParts,
    KeyTrigger,
    KeyTriggerParts,
    ParsedTrigger,
    PointerTrigger,
    PointerTriggerParts,
    Trigger,
    TriggerButton,
    TriggerDirection,
    TriggerModifier,
    TriggerModifierName,
    WheelTrigger,
    WheelTriggerParts,
} from "gnoblin/bindings/trigger_types";
export type { BindingClient, BindingEvent, BindingOptions, DragEvent, Point } from "gnoblin/bindings/types";
export * from "gnoblin/input";
export * from "gnoblin/inspect";
export * from "gnoblin/dialogs";
export * from "gnoblin/authentication";
export * from "gnoblin/idle";
export * from "gnoblin/launches";
export { growRect, isNoInset, NO_INSET, sameInset, shrinkRect } from "gnoblin/inset";
export type { FrameInset } from "gnoblin/inset";
// The host API of `gnoblin.session`, `gnoblin.runtime`, `gnoblin.process` and `gnoblin.timers`: the classes a script
// holds and the shapes it reads. The module that builds them (`HostApi`) stays with the host.
export { Operation, Timer } from "gnoblin/operation";
export type { OperationError, OperationStatus, Subscription } from "gnoblin/operation";
export type { ErrorCode } from "gnoblin/errors";
export { Process, ProcessListener } from "gnoblin/process";
export type { ProcessExit, ProcessSignal, SpawnOptions, StreamMode } from "gnoblin/process";
export type { FocusHistoryFilter } from "gnoblin/session/focus_history";
export { RuntimeListener, SessionListener } from "gnoblin/session/events";
export type { ConfigReloaded, ConfigReloadFailed } from "gnoblin/session/events";
export type { ListenerHost, Prefixed, Subscribe, Subscriptions, Unsubscribe } from "gnoblin/subscriptions";
export type {
    Accepted,
    LockRequest,
    LockState,
    ReloadResult,
    SessionStatus,
    Version,
} from "gnoblin/session/types";
export type { PropertyBinding, PropertyBindings } from "gnoblin/properties";
export type { RotationInit, ScaleInit, TransformInit, Vec3Like } from "gnoblin/math/spatial";
export type { LockAnswer, LockBackend } from "gnoblin/lock";
// The device classes of a seat and the base class of the shell's objects. The settings ledger stays with the host.
export { InputDevice, Keyboard, Mouse, Tablet, Touchpad, Touchscreen } from "gnoblin/devices";
export type { DeviceBindOptions } from "gnoblin/devices";
export { NativeObject } from "gnoblin/native_object";
export { VirtualOutput } from "gnoblin/virtual_output";
export type { VirtualOutputAttachment, VirtualOutputOptions } from "gnoblin/virtual_output";
