/**
 * Playwright E2E configuration for CONNECT Code Desktop.
 *
 * Addresses P0-4 from the GUI Implementation Audit Report:
 * - test:e2e script referenced a non-existent playwright.config.ts
 * - No E2E fixture existed for CODE-E2E-001 / COW-DOC-E2E-001 / COW-IMG-E2E-001
 *
 * This config enables end-to-end testing of the packaged/unpackaged Electron app,
 * covering Code tab, Cowork document/image workflows, and security boundaries.
 */
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./test-e2e",
  timeout: 120_000,
  expect: {
    timeout: 10_000,
  },
  fullyParallel: false, // Electron tests must be sequential (single instance lock)
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: 1,
  reporter: process.env.CI ? "github" : "html",
  use: {
    trace: "on-first-retry",
    video: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [
    {
      name: "Code",
      testMatch: /code\.spec\.ts$/,
    },
    {
      name: "CoworkDocument",
      testMatch: /cowork-document\.spec\.ts$/,
    },
    {
      name: "CoworkImage",
      testMatch: /cowork-image\.spec\.ts$/,
    },
    {
      name: "Security",
      testMatch: /security\.spec\.ts$/,
    },
    {
      name: "Recovery",
      testMatch: /recovery\.spec\.ts$/,
    },
  ],
});
