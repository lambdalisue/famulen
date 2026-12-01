import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Page, test } from "@playwright/test";
import { call, visit } from "./support";

/** Have the stand-in Claude Code be logged out, as when its login has run out. */
const logOut = () => writeFileSync(join(process.env.E2E_GATES ?? "", "claude-logged-out"), "");

/** Log Claude Code in from the models page, with the code its own page would show. */
async function logIn(page: Page, code = "e2e-code") {
  const section = page.getByRole("region", { name: "Claude Code へのログイン" });
  await section.getByRole("button", { name: /ログイン/ }).click();
  await expect(section.getByRole("link", { name: "https://claude.ai/oauth/authorize?state=e2e" })).toBeVisible();
  await section.getByLabel("ログインのコード").fill(code);
  await section.getByRole("button", { name: "ログインする", exact: true }).click();
  return section;
}

test("Claude Code is logged in from the models page with the code its own page shows, and again after a wrong one", async ({ page }) => {
  logOut();
  await visit(page, "/settings/models", "設定 · 登録したモデル");
  const section = page.getByRole("region", { name: "Claude Code へのログイン" });
  await expect(section).toContainText("ログインしていない");

  await logIn(page, "wrong-code");
  await expect(section).toContainText("Invalid code");

  await section.getByRole("button", { name: "もう一度ログインする" }).click();
  await section.getByLabel("ログインのコード").fill("e2e-code");
  await section.getByRole("button", { name: "ログインする", exact: true }).click();

  await expect(section).toContainText("ログインしている（2100年1月1日 09:00 まで）");
  await expect(section.getByRole("link", { name: /oauth/ })).toHaveCount(0);
});

test("a login called off takes no code and leaves the page as it was", async ({ page }) => {
  await visit(page, "/settings/models", "設定 · 登録したモデル");
  const section = page.getByRole("region", { name: "Claude Code へのログイン" });
  await section.getByRole("button", { name: "ログインし直す" }).click();
  await expect(section.getByLabel("ログインのコード")).toBeVisible();

  await section.getByRole("button", { name: "やめる" }).click();

  await expect(section.getByLabel("ログインのコード")).toHaveCount(0);
  await expect(section).toContainText("ログインしている");
});

test("a turn that fails for want of login waits in the inbox until Claude Code is logged in again", async ({ page, request }) => {
  await call(request, "ConsoleService", "Send", { text: "e2e-logged-out" });
  await expect
    .poll(async () => (await call<{ claudeLoginLostAtMs?: string }>(request, "ConsoleService", "GetInbox")).claudeLoginLostAtMs)
    .toBeTruthy();

  await visit(page, "/", /^ホーム · /);
  const card = page.getByTestId("claude-login-lost");
  await expect(card).toContainText("Claude Code のログインが切れている");
  await card.getByRole("link", { name: "ログインし直す" }).click();
  await expect(page).toHaveURL(/\/settings\/models$/);

  const section = await logIn(page);
  await expect(section).toContainText("ログインしている");

  await visit(page, "/", /^ホーム · /);
  await expect(page.getByTestId("claude-login-lost")).toHaveCount(0);
});
