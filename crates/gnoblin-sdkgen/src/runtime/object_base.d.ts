// The parts of the object runtime a script sees.

/** A listener of an object's signal or property. It lasts until it is stopped or the generation ends. */
export declare class Listener {
  /** Stops hearing. A second call does nothing. */
  stop(): void;
}

/** Why a call failed. */
export type ErrorCode =
  | "invalid_argument"
  | "not_found"
  | "already_exists"
  | "invalid_state"
  | "read_only"
  | "unsupported"
  | "denied"
  | "busy"
  | "cancelled"
  | "timed_out"
  | "unavailable"
  | "internal"
  | "config_rejected";

/**
 * What a failed call on a library object throws. `code` says why and `target` names the object and member, as in `Client#7.x`; the
 * message begins with the target. A bad argument throws a `TypeError` or a `RangeError` instead.
 */
export declare class GnoblinError extends Error {
  /** Stable reason code for this failure. */
  readonly code: ErrorCode;
  /** The object and member the failed call named. */
  readonly target: string;
  constructor(code: ErrorCode, target: string, message: string);
}

/** How a property is written over a time. */
export interface Timing {
  /** The duration in seconds. */
  seconds: number;
  /** Seconds the start value is held before the change begins. */
  delay?: number;
  /** The `tween` node whose progress drives the write, when there is one. */
  tween?: number;
  /** The curve: progress from 0 to 1, spread evenly over the duration. */
  samples?: number[];
}
