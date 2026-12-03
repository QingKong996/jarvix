import { contextBridge, ipcRenderer, webUtils, type IpcRendererEvent } from "electron";
import {
    IPC_EVENT_CHANNEL,
    IPC_METHOD_CHANNELS,
    type JarvixBridge,
    type JarvixEventBatch
} from "../protocol/ipc.ts";

const methods = Object.fromEntries(Object.entries(IPC_METHOD_CHANNELS).map(([method, channel]) => [
    method,
    (...args: unknown[]) => ipcRenderer.invoke(channel, ...args)
])) as Pick<JarvixBridge, keyof typeof IPC_METHOD_CHANNELS>;

const bridge: JarvixBridge = {
    ...methods,
    platform: process.platform,
    pathForFile(file) {
        return webUtils.getPathForFile(file as Parameters<typeof webUtils.getPathForFile>[0]);
    },
    onEvents(listener) {
        const handler = (_event: IpcRendererEvent, batch: JarvixEventBatch): void => listener(batch);
        ipcRenderer.on(IPC_EVENT_CHANNEL, handler);
        return () => {
            ipcRenderer.removeListener(IPC_EVENT_CHANNEL, handler);
        };
    }
};

contextBridge.exposeInMainWorld("jarvix", bridge);
