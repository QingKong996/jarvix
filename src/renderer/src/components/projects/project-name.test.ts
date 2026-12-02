import { expect, test } from "vitest";
import { projectNameFromPath } from "./project-name.ts";

test("reads the last path segment across Windows and POSIX paths", () => {
    expect(projectNameFromPath("C:\\work\\jarvix")).toBe("jarvix");
    expect(projectNameFromPath("/home/user/jarvix/")).toBe("jarvix");
    expect(projectNameFromPath("C:\\")).toBe("C:");
});
