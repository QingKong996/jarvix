const SEARCH_URL = "https://www.bing.com/search?q=";
const URL_SCHEME = /^[a-z][a-z\d+.-]*:\/\//i;

function supportedUrl(value: string): string | null {
    try {
        const url = new URL(value);
        return url.protocol === "http:" || url.protocol === "https:"
            ? url.toString()
            : null;
    } catch {
        return null;
    }
}

function isLocalHost(hostname: string): boolean {
    const host = hostname.toLowerCase();
    if (
        host === "localhost"
        || host.endsWith(".localhost")
        || host.endsWith(".local")
        || host === "[::1]"
        || host === "0.0.0.0"
    ) {
        return true;
    }
    const octets = host.split(".").map(Number);
    if (
        octets.length !== 4
        || octets.some((octet) => !Number.isInteger(octet) || octet < 0 || octet > 255)
    ) {
        return false;
    }
    const first = octets[0]!;
    const second = octets[1]!;
    return first === 10
        || first === 127
        || (first === 169 && second === 254)
        || (first === 172 && second >= 16 && second <= 31)
        || (first === 192 && second === 168);
}

function hostUrl(value: string): string | null {
    try {
        const url = new URL(`http://${value}`);
        if (!isLocalHost(url.hostname)) {
            url.protocol = "https:";
        }
        return supportedUrl(url.toString());
    } catch {
        return null;
    }
}

export function resolveWebAddress(input: string): string | null {
    const value = input.trim();
    if (!value) {
        return null;
    }
    if (URL_SCHEME.test(value)) {
        return supportedUrl(value) ?? `${SEARCH_URL}${encodeURIComponent(value)}`;
    }
    const looksLikeHost = !/\s/.test(value) && (
        value.includes(".") ||
        value.startsWith("localhost") ||
        value.startsWith("[")
    );
    return looksLikeHost
        ? hostUrl(value) ?? `${SEARCH_URL}${encodeURIComponent(value)}`
        : `${SEARCH_URL}${encodeURIComponent(value)}`;
}
