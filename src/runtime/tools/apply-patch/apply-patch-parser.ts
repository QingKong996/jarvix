/**
 * OpenAI apply_patch compatibility.
 * Ported from https://github.com/openai/codex/tree/main/codex-rs/apply-patch
 * Format reference: https://developers.openai.com/api/docs/guides/tools-apply-patch
 */

export type UpdateFileChunk = {
    changeContext: string | null;
    oldLines: string[];
    newLines: string[];
    contextLineIndices: Array<[number, number]>;
    isEndOfFile: boolean;
};

export type ApplyPatchHunk =
    | {
        kind: "add";
        path: string;
        contents: string;
    }
    | {
        kind: "delete";
        path: string;
    }
    | {
        kind: "update";
        path: string;
        movePath: string | null;
        chunks: UpdateFileChunk[];
    };

export type ParsedApplyPatch = {
    hunks: ApplyPatchHunk[];
    environmentId: string | null;
};

export class ApplyPatchParseError extends Error {
    readonly lineNumber: number | undefined;

    constructor(message: string, lineNumber?: number) {
        super(message);
        this.name = "ApplyPatchParseError";
        this.lineNumber = lineNumber;
    }
}

const BEGIN_PATCH_MARKER = "*** Begin Patch";
const END_PATCH_MARKER = "*** End Patch";
const ADD_FILE_MARKER = "*** Add File: ";
const DELETE_FILE_MARKER = "*** Delete File: ";
const UPDATE_FILE_MARKER = "*** Update File: ";
const MOVE_TO_MARKER = "*** Move to: ";
const EOF_MARKER = "*** End of File";
const CHANGE_CONTEXT_MARKER = "@@ ";
const EMPTY_CHANGE_CONTEXT_MARKER = "@@";
const ENVIRONMENT_ID_MARKER = "*** Environment ID:";

type UpdateHunk = Extract<ApplyPatchHunk, { kind: "update" }>;

/** Parse the OpenAI apply_patch text format without touching the filesystem. */
export function parseApplyPatch(patch: string): ParsedApplyPatch {
    const lines = patchLines(patch);
    const hunks: ApplyPatchHunk[] = [];
    let environmentId: string | null = null;
    let updateHeaderLine = 0;
    let ended = false;

    for (const [index, line] of lines.entries()) {
        if (index === 0) continue;
        const lineNumber = index + 1;
        if (ended) {
            if (line.trim()) throw new ApplyPatchParseError("The last line of the patch must be '*** End Patch'");
            continue;
        }

        const active = hunks.at(-1);
        const header = active?.kind === "update" ? line.trimEnd() : line.trim();
        if (!active && header.startsWith(ENVIRONMENT_ID_MARKER)) {
            if (environmentId !== null) {
                throw new ApplyPatchParseError("apply_patch environment_id cannot be specified more than once");
            }
            environmentId = header.slice(ENVIRONMENT_ID_MARKER.length).trim();
            if (!environmentId) throw new ApplyPatchParseError("apply_patch environment_id cannot be empty");
            continue;
        }

        const next = parseHunkHeader(header);
        if (next || header === END_PATCH_MARKER) {
            if (active?.kind === "update") {
                const chunk = active.chunks.at(-1);
                if (!chunk) {
                    throw new ApplyPatchParseError(`Update file hunk for path '${active.path}' is empty`, updateHeaderLine);
                }
                if (!hasLines(chunk)) {
                    if (!next) throw new ApplyPatchParseError("Update hunk does not contain any lines", lineNumber);
                    unexpectedUpdateLine(header, lineNumber);
                }
            }
            if (next) {
                hunks.push(next);
                updateHeaderLine = lineNumber;
            } else {
                ended = true;
            }
        } else if (active?.kind === "update") {
            appendUpdateLine(active, line, header, lineNumber);
        } else if (active?.kind === "add" && line.startsWith("+")) {
            active.contents += `${line.slice(1)}\n`;
        } else {
            invalidHunkHeader(line, lineNumber);
        }
    }

    if (!ended) throw new ApplyPatchParseError("The last line of the patch must be '*** End Patch'");
    return { hunks, environmentId };
}

function parseHunkHeader(line: string): ApplyPatchHunk | undefined {
    if (line.startsWith(ADD_FILE_MARKER)) {
        return { kind: "add", path: line.slice(ADD_FILE_MARKER.length), contents: "" };
    }
    if (line.startsWith(DELETE_FILE_MARKER)) {
        return { kind: "delete", path: line.slice(DELETE_FILE_MARKER.length) };
    }
    if (line.startsWith(UPDATE_FILE_MARKER)) {
        return { kind: "update", path: line.slice(UPDATE_FILE_MARKER.length), movePath: null, chunks: [] };
    }
}

function appendUpdateLine(hunk: UpdateHunk, line: string, marker: string, lineNumber: number): void {
    const last = hunk.chunks.at(-1);
    const startsChunk = marker === EMPTY_CHANGE_CONTEXT_MARKER || marker.startsWith(CHANGE_CONTEXT_MARKER);
    if (last?.isEndOfFile) {
        if (!marker) return;
        if (!startsChunk) expectedChangeContext(line, lineNumber);
    }
    if (!last && hunk.movePath === null && marker.startsWith(MOVE_TO_MARKER)) {
        hunk.movePath = marker.slice(MOVE_TO_MARKER.length);
    } else if (startsChunk) {
        if (last && !hasLines(last)) unexpectedUpdateLine(line, lineNumber);
        const context = marker.slice(CHANGE_CONTEXT_MARKER.length) || null;
        hunk.chunks.push(newUpdateChunk(context));
    } else if (marker === EOF_MARKER) {
        if (!last || !hasLines(last)) {
            throw new ApplyPatchParseError("Update hunk does not contain any lines", lineNumber);
        }
        last.isEndOfFile = true;
    } else {
        const prefix = line[0] ?? " ";
        if (prefix !== " " && prefix !== "+" && prefix !== "-") {
            if (last && hasLines(last)) expectedChangeContext(line, lineNumber);
            unexpectedUpdateLine(line, lineNumber);
        }
        const chunk = last ?? newUpdateChunk(null);
        if (!last) hunk.chunks.push(chunk);
        if (prefix === " ") chunk.contextLineIndices.push([chunk.oldLines.length, chunk.newLines.length]);
        const content = line.slice(1);
        if (prefix !== "+") chunk.oldLines.push(content);
        if (prefix !== "-") chunk.newLines.push(content);
    }
}

function hasLines(chunk: UpdateFileChunk): boolean {
    return chunk.oldLines.length > 0 || chunk.newLines.length > 0;
}

function expectedChangeContext(line: string, lineNumber: number): never {
    throw new ApplyPatchParseError(`Expected update hunk to start with a @@ context marker, got: '${line}'`, lineNumber);
}

function unexpectedUpdateLine(line: string, lineNumber: number): never {
    throw new ApplyPatchParseError(
        `Unexpected line found in update hunk: '${line}'. Every line should start with ' ' (context line), '+' (added line), or '-' (removed line)`,
        lineNumber
    );
}

function invalidHunkHeader(line: string, lineNumber: number): never {
    throw new ApplyPatchParseError(
        `'${line.trim()}' is not a valid hunk header. Valid hunk headers: '*** Add File: {path}', '*** Delete File: {path}', '*** Update File: {path}'`,
        lineNumber
    );
}

function newUpdateChunk(changeContext: string | null): UpdateFileChunk {
    return {
        changeContext,
        oldLines: [],
        newLines: [],
        contextLineIndices: [],
        isEndOfFile: false
    };
}

function patchLines(patch: string): string[] {
    const input = patch.trim().split("\n").map((line) => line.replace(/\r$/, ""));
    const lines = isHeredocWrapper(input) ? input.slice(1, -1) : input;
    if (lines[0]?.trim() !== BEGIN_PATCH_MARKER) {
        throw new ApplyPatchParseError(
            "The first line of the patch must be '*** Begin Patch'"
        );
    }
    if (lines.at(-1)?.trim() !== END_PATCH_MARKER) {
        throw new ApplyPatchParseError("The last line of the patch must be '*** End Patch'");
    }
    return lines;
}

function isHeredocWrapper(lines: string[]): boolean {
    const first = lines[0];
    const last = lines.at(-1);
    return lines.length >= 4
        && (first === "<<EOF" || first === "<<'EOF'" || first === "<<\"EOF\"")
        && last !== undefined
        && last.endsWith("EOF");
}
