// Type augmentation for `expect(...)` in test files: this entry declares the
// jest-dom matchers on vitest's `Assertion` interface.
import "@testing-library/jest-dom/vitest";
import * as matchers from "@testing-library/jest-dom/matchers";
import { expect } from "vitest";

// Register the DOM matchers explicitly instead of relying only on the
// side-effectful registration inside "@testing-library/jest-dom/vitest": that
// entry calls `expect.extend` on whichever `vitest` module *it* resolves, which
// is not necessarily the `expect` instance the test files use (vitest 4 /
// chai 6). Extending the `expect` imported here guarantees the matchers are
// visible to every test, and yields `Invalid Chai property` otherwise.
expect.extend(matchers);

Object.defineProperty(window, "matchMedia", {
  writable: true,
  value: (query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }),
});
