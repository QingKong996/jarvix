import type { JarvixEvent } from "../../../protocol/event.ts";
import { appendBoundedOutput, type ToolTaskSnapshot } from "../../../protocol/tool.ts";
import { createSessionMapStore } from "../stores/session-map-store.ts";

/** Apply only live background-task events. Persisted session history intentionally restores none. */
export function reduceBackgroundTasks(
    tasks: readonly ToolTaskSnapshot[],
    events: readonly JarvixEvent[]
): readonly ToolTaskSnapshot[] {
    let next = tasks;
    for (const event of events) {
        switch (event.type) {
            case "backgroundTask.start": {
                const index = next.findIndex((task) => task.id === event.task.id);
                next = index === -1
                    ? [...next, event.task]
                    : next.map((task) => task.id === event.task.id ? event.task : task);
                break;
            }
            case "backgroundTask.output":
                next = next.map((task) => (
                    task.id === event.taskId && task.status === "running"
                        ? {
                            ...task,
                            output: appendBoundedOutput(task.output, event.output),
                            truncatedCharacters: Math.max(
                                task.truncatedCharacters,
                                event.truncatedCharacters
                            )
                        }
                        : task
                ));
                break;
            case "backgroundTask.end":
            case "backgroundTask.consume":
                next = next.flatMap((task) => {
                    if (task.id !== event.task.id) {
                        return [task];
                    }
                    const updated = { ...task, ...event.task };
                    if (updated.status !== "running" && updated.unreadCharacters === 0) {
                        return [];
                    }
                    return [updated];
                });
                break;
            case "backgroundTask.discard":
                next = next.filter((task) => task.id !== event.task.id);
                break;
            default:
                break;
        }
    }
    return next;
}

const store = createSessionMapStore(reduceBackgroundTasks);

export const ingestBackgroundTasks = store.ingest;
export const clearBackgroundTasks = store.clear;
export const backgroundTasksFor = store.get;
export const useBackgroundTasks = store.use;
