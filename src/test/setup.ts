import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";

// vitest の globals を使っていないので Testing Library の自動 cleanup が効かない。ここで共通に行う
afterEach(cleanup);
