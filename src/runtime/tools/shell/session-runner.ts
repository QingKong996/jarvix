import { randomUUID } from "node:crypto";
import {
    spawn,
    type ChildProcessWithoutNullStreams,
    type StdioOptions
} from "node:child_process";
import { shellLaunch } from "./launch.ts";
import { appendOutput, type ShellSession } from "./session.ts";

type StartShellSessionOptions = {
    command: string;
    cwd: string;
    listener: (chunk: string) => void;
    sharedSlotHeld: boolean;
    register(session: ShellSession): void;
    onFinished(session: ShellSession): void;
};

export function startShellSession(options: StartShellSessionOptions): ShellSession {
    const {
        command,
        cwd,
        listener,
        sharedSlotHeld,
        register,
        onFinished
    } = options;
    const launch = shellLaunch(command);
    const stdio: StdioOptions = ["pipe", "pipe", "pipe"];
    const child = spawn(launch.command, launch.args, {
        cwd,
        env: process.env,
        stdio,
        windowsHide: true,
        detached: process.platform !== "win32"
    }) as ChildProcessWithoutNullStreams;

    let resolveDone!: () => void;
    const done = new Promise<void>((resolvePromise) => {
        resolveDone = resolvePromise;
    });
    const session: ShellSession = {
        id: randomUUID(),
        command,
        cwd,
        child,
        output: "",
        truncatedCharacters: 0,
        truncationNoticeSent: false,
        broadcastOffset: 0,
        readOffset: 0,
        commandQueue: [],
        commandQueueChars: 0,
        writing: false,
        retained: false,
        sharedSlotHeld,
        ended: false,
        exitCode: null,
        error: null,
        done,
        finish: () => {
            if (session.ended) {
                return;
            }
            session.ended = true;
            session.listener = null;
            session.commandQueue.length = 0;
            session.commandQueueChars = 0;
            session.writing = false;
            const exitListener = session.exitListener;
            session.exitListener = null;
            onFinished(session);
            resolveDone();
            exitListener?.();
        },
        listener,
        exitListener: null
    };
    register(session);

    const finishSession = (): void => {
        session.finish();
    };

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => appendOutput(session, chunk));
    child.stderr.on("data", (chunk: string) => appendOutput(session, chunk));
    child.once("error", (error) => {
        session.error = error.message;
        finishSession();
    });
    child.once("close", (code) => {
        session.exitCode = code;
        finishSession();
    });
    child.stdin.on("error", (error) => {
        session.error = error.message;
        finishSession();
    });
    return session;
}
