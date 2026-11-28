# Error codes

One set of codes covers every failure of the API, and the codes are snake_case. The reference's Errors page reads this table.

| Code               | Meaning                                                                    |
| ------------------ | -------------------------------------------------------------------------- |
| `invalid_argument` | An argument is invalid.                                                    |
| `not_found`        | The object or resource does not exist, or has ended.                       |
| `already_exists`   | The id, name or trigger is taken.                                          |
| `invalid_state`    | The object is not in a state that allows the call, such as a detached one. |
| `read_only`        | The property or collection cannot be written.                              |
| `unsupported`      | The compositor or the machine cannot perform the operation.                |
| `denied`           | Session policy, logind, polkit or the compositor rejected the operation.   |
| `busy`             | Something exclusive is already running or in use.                          |
| `cancelled`        | `cancel()` or the caller stopped the operation.                            |
| `timed_out`        | The operation reached its deadline.                                        |
| `unavailable`      | The compositor or a session service is not ready, or there is no seat.     |
| `internal`         | An unexpected error occurred, such as a throw inside `map`.                |
| `config_rejected`  | The configuration document refused a value, or a reload was refused.       |
