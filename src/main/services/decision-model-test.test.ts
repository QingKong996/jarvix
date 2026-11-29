import { expect, test, vi } from "vitest";
import { testDecisionModel } from "./decision-model-test.ts";

test("tests the current decision model configuration and accepts a valid answer", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(
        JSON.stringify({
            model: "jev-test",
            answers: {
                canAnswer: { noul: 0.98 }
            },
            usage: {
                input_tokens: 12,
                output_tokens: 1
            }
        }),
        {
            status: 200,
            headers: { "content-type": "application/json" }
        }
    ));

    const result = await testDecisionModel({
        protocol: "typesafe-system-one",
        baseUrl: "https://decisions.example.com/v1/systemone",
        apiKey: "test-key",
        model: "jev-test"
    }, request);

    expect(result).toEqual({
        ok: true,
        model: "jev-test"
    });
    expect(request).toHaveBeenCalledOnce();
    const [url, init] = request.mock.calls[0]!;
    expect(url).toBe("https://decisions.example.com/v1/systemone");
    expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer test-key");
    const body = JSON.parse(String(init?.body));
    expect(body.model).toBe("jev-test");
    expect(JSON.stringify(body.questions)).toContain("Can you answer");
});

test("reports a missing API key without making a request", async () => {
    const original = process.env.TYPESAFE_API_KEY;
    delete process.env.TYPESAFE_API_KEY;
    try {
        const request = vi.fn<typeof fetch>();
        const result = await testDecisionModel({
            protocol: "typesafe-system-one"
        }, request);

        expect(result).toEqual({
            ok: false,
            error: "No API key is configured."
        });
        expect(request).not.toHaveBeenCalled();
    } finally {
        if (original === undefined) {
            delete process.env.TYPESAFE_API_KEY;
        } else {
            process.env.TYPESAFE_API_KEY = original;
        }
    }
});
