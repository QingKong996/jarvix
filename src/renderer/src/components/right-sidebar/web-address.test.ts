import { expect, test } from "vitest";
import { resolveWebAddress } from "./web-address.ts";

test("resolves hostnames and full URLs", () => {
    expect(resolveWebAddress("https://example.com/docs")).toBe(
        "https://example.com/docs"
    );
    expect(resolveWebAddress("example.com")).toBe("https://example.com/");
    expect(resolveWebAddress("localhost:3000")).toBe("http://localhost:3000/");
    expect(resolveWebAddress("127.0.0.1:5173")).toBe("http://127.0.0.1:5173/");
    expect(resolveWebAddress("192.168.1.20:8080/admin")).toBe(
        "http://192.168.1.20:8080/admin"
    );
});

test("uses web search for text and unsupported schemes", () => {
    expect(resolveWebAddress("jarvix desktop app")).toBe(
        "https://www.bing.com/search?q=jarvix%20desktop%20app"
    );
    expect(resolveWebAddress("javascript://alert(1)")).toBe(
        "https://www.bing.com/search?q=javascript%3A%2F%2Falert(1)"
    );
    expect(resolveWebAddress("   ")).toBeNull();
});
