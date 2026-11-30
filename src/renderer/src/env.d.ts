import type { JarvixBridge } from "../../protocol/ipc.ts";
import type { DetailedHTMLProps, HTMLAttributes } from "react";

type WebviewElement = HTMLElement & {
    src: string;
    getURL(): string;
    canGoBack(): boolean;
    canGoForward(): boolean;
    goBack(): void;
    goForward(): void;
    reload(): void;
    stop(): void;
    loadURL(url: string): Promise<void>;
};

declare global {
    interface Window {
        jarvix: JarvixBridge;
    }

    namespace JSX {
        interface IntrinsicElements {
            webview: DetailedHTMLProps<
                HTMLAttributes<WebviewElement>,
                WebviewElement
            > & {
                src?: string;
                partition?: string;
                webpreferences?: string;
            };
        }
    }
}

export {};
