import { afterEach, expect, test } from "vitest";
import {
    activateTranscriptSession,
    beginTurn,
    clearTranscriptSession,
    getLive,
    ingest
} from "./transcript-store.ts";

afterEach(() => {
    clearTranscriptSession("session-a");
    clearTranscriptSession("session-b");
});

test("keeps background session streams isolated and restores them on switch", () => {
    activateTranscriptSession("session-a", []);
    beginTurn("session-a", "first prompt");
    ingest("session-a", [
        { type: "start" },
        { type: "text.delta", index: 0, delta: "background " }
    ]);

    activateTranscriptSession("session-b", []);
    ingest("session-a", [
        { type: "text.delta", index: 0, delta: "stream" }
    ]);

    expect(getLive()).toBeNull();

    activateTranscriptSession("session-a", []);
    expect(getLive()?.blocks).toEqual([
        {
            index: 0,
            kind: "text",
            text: "background stream"
        }
    ]);
});
