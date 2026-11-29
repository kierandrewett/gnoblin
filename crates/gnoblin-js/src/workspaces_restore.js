// What the engine asks of the native std library around a shell's entry and a reload, written over its public classes.
//
// A generation on the native library keeps its workspaces in the library, so the engine has no script object to ask. It imports this module
// when it needs one of the three calls below, and only when the shell imported the std library (`gnoblin.workspaces` exists).
//
//   entryLoaded()       the entry has loaded: a shell that declared no workspace gets the floating `desktop`.
//   snapshot()          which window is on which workspace, which workspace each output shows, and what the library remembers of the windows
//                       that a reload would lose. The node ids are the text a client's `id` reads: a compositor's node number does not fit
//                       a script number.
//   reconcile(before)   gives the next generation back what `snapshot` took from the last one.

import { gnoblin } from "gnoblin-core";
import { ClientState, Desks, WindowState } from "gnoblin-std";

/** A rectangle as the four numbers a snapshot keeps, or null. */
const rectNumbers = (rect) => (rect ? [rect.x, rect.y, rect.width, rect.height] : null);

/** A rectangle from the four numbers a snapshot keeps, or undefined. */
const rectOf = (numbers) =>
    numbers && numbers.length === 4
        ? { x: numbers[0], y: numbers[1], width: numbers[2], height: numbers[3] }
        : undefined;

/** A frame inset as the four numbers a snapshot keeps (top, right, bottom, left), or null. */
const insetNumbers = (inset) => (inset ? [inset.top, inset.right, inset.bottom, inset.left] : null);

/** A frame inset from the four numbers a snapshot keeps, or undefined. */
const insetOf = (numbers) =>
    numbers && numbers.length === 4
        ? { top: numbers[0], right: numbers[1], bottom: numbers[2], left: numbers[3] }
        : undefined;

export function entryLoaded() {
    gnoblin.workspaces.entryLoaded();
}

/** What the library remembers of each window beyond where it is: the rectangles it goes back to, where the user left it, its snap and the
 * room its frame had when it was last fitted. A window that has none of them is left out. */
function keptWindows() {
    const windowState = WindowState.get();
    const kept = [];
    for (const client of gnoblin.clients.toList()) {
        const state = ClientState.of(client);
        const rects = windowState.kept(client);
        const snap = state.snap;
        const leftAt = state.floatingBounds;
        const fitted = state.fitted;
        if (!rects.floating && !rects.windowed && !snap && !leftAt && !fitted) {
            continue;
        }
        kept.push({
            node: client.id,
            floating: rectNumbers(rects.floating),
            windowed: rectNumbers(rects.windowed),
            leftAt: rectNumbers(leftAt),
            zone: snap ? snap.zone : null,
            snapFloating: rectNumbers(snap ? snap.floating : null),
            inset: insetNumbers(fitted),
        });
    }
    return kept;
}

export function snapshot() {
    const workspaces = gnoblin.workspaces.list;
    const outputs = gnoblin.outputs.toList();
    const primary = outputs.find((output) => output.primary);
    const shown = (primary ? primary.workspace : undefined) ?? workspaces.find((workspace) => workspace.active);
    return {
        active: shown ? shown.id : null,
        workspaces: workspaces.map((workspace) => ({
            id: workspace.id,
            clients: workspace.clients.members.map((client) => client.id),
        })),
        outputs: outputs.flatMap((output) => {
            const on = output.workspace;
            return on ? [{ output: output.name, workspace: on.id }] : [];
        }),
        kept: keptWindows(),
    };
}

/** Gives back what `keptWindows` took, to the windows that are still there. */
function restoreKept(kept) {
    const windowState = WindowState.get();
    const desks = Desks.get();
    for (const entry of kept) {
        const client = gnoblin.clients.get(entry.node);
        if (client === undefined || !client.alive) {
            continue;
        }
        const state = ClientState.of(client);
        const floating = rectOf(entry.floating);
        const windowed = rectOf(entry.windowed);
        if (floating || windowed) {
            windowState.keep(client, { floating, windowed });
        }
        const fitted = insetOf(entry.inset);
        if (fitted) {
            state.fitted = fitted;
        }
        const leftAt = rectOf(entry.leftAt);
        if (leftAt) {
            state.floatingBounds = leftAt;
        }
        const snapFloating = rectOf(entry.snapFloating);
        if (entry.zone && snapFloating) {
            desks.restoreSnap(client, entry.zone, snapFloating);
        }
    }
}

/**
 * Gives each window back to the workspace of its id; a workspace the new config lacks sends its windows to the first one, where a layout
 * places them as arrivals. A window that stays on the workspace of its id is not an arrival, so a floating window keeps its place. Each
 * output shows what it showed, and the primary output the workspace the snapshot calls active.
 */
export function reconcile(before) {
    restoreKept(before.kept ?? []);
    const desks = Desks.get();
    const workspaces = gnoblin.workspaces.list;
    for (const entry of before.workspaces) {
        const same = workspaces.find((workspace) => workspace.id === entry.id);
        const target = same ?? workspaces[0];
        for (const id of entry.clients) {
            const client = gnoblin.clients.get(id);
            if (target !== undefined && client !== undefined) {
                desks.restoreClient(target, client, same === undefined);
            }
        }
    }
    const outputs = gnoblin.outputs.toList();
    const wanted = [];
    for (const shown of before.outputs ?? []) {
        const output = outputs.find((one) => one.name === shown.output);
        const workspace = workspaces.find((one) => one.id === shown.workspace);
        if (output !== undefined && workspace !== undefined) {
            wanted.push([workspace, output]);
        }
    }
    const primary = outputs.find((output) => output.primary);
    const active = workspaces.find((workspace) => workspace.id === before.active);
    if (primary !== undefined && active !== undefined && !wanted.some(([, output]) => output.id === primary.id)) {
        wanted.push([active, primary]);
    }
    for (const [workspace, output] of wanted) {
        output.show(workspace);
    }
}
