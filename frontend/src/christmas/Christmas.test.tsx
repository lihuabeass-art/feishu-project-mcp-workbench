// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import bootstrap from "../../public/theme-init.js?raw";
import { readFileSync } from "node:fs";
import { URL as FileURL } from "node:url";
import {
  appearanceStorageKey,
  themeStorageKey,
  ThemeProvider,
  useTheme,
} from "../ThemeProvider";
import { giftYearKey, manualYearKey } from "./useChristmasSeason";
import {
  ChristmasForest,
  ChristmasGarland,
  ChristmasVillage,
} from "./ChristmasArt";

const date = (day: number, hour = 12) => new Date(2026, 11, day, hour);
const root = document.documentElement;
const gift = () => screen.queryByRole("dialog", { name: "Merry Christmas" });
const open = () =>
  fireEvent.click(screen.getByRole("button", { name: "拆开礼物" }));
const boot = () =>
  new Function("window", "document", "localStorage", bootstrap)(
    window,
    document,
    localStorage,
  );
const refresh = () =>
  act(() => {
    window.dispatchEvent(new Event("focus"));
  });
const advance = (ms: number) =>
  act(() => {
    vi.advanceTimersByTime(ms);
  });
let dark: MediaQueryList;
let reduce: MediaQueryList;

function Controls() {
  const { replayGift, setAppearance, setTheme } = useTheme();
  return (
    <>
      <input aria-label="草稿" />
      <button onClick={() => setAppearance("classic")}>经典</button>
      <button onClick={() => setAppearance("christmas")}>雪境</button>
      <button onClick={() => setTheme("dark")}>暗黑</button>
      <button onClick={replayGift}>重看</button>
      <ChristmasForest />
      <ChristmasGarland />
      <ChristmasVillage />
    </>
  );
}
const mount = () =>
  render(
    <StrictMode>
      <ThemeProvider>
        <Controls />
      </ThemeProvider>
    </StrictMode>,
  );

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(date(24));
  dark = Object.assign(new EventTarget(), { matches: false }) as MediaQueryList;
  reduce = Object.assign(new EventTarget(), {
    matches: false,
  }) as MediaQueryList;
  vi.stubGlobal("matchMedia", (query: string) =>
    query.includes("reduced-motion") ? reduce : dark,
  );
  localStorage.clear();
  document.head.innerHTML = '<meta name="theme-color" content="#f3f5f3">';
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  delete root.dataset.theme;
  delete root.dataset.appearance;
  root.style.removeProperty("color-scheme");
});

it("12 月 24 日安装后沿用旧风格，常开跨本地零点弹出礼物，次日还原且不动草稿", () => {
  vi.setSystemTime(new Date(2026, 11, 24, 23, 59, 59));
  localStorage.setItem(appearanceStorageKey, "pearl");
  boot();
  expect(root.dataset.appearance).toBe("pearl");
  const app = mount();
  const draft = screen.getByLabelText("草稿") as HTMLInputElement;
  fireEvent.change(draft, { target: { value: "编辑中" } });
  advance(999);
  expect(gift()).toBeNull();
  advance(1);
  expect(root.dataset.appearance).toBe("christmas");
  expect(gift()?.textContent).toContain("窗外未必有雪，这里有。");
  expect(screen.queryByText(/杨顺/)).toBeNull();
  expect(localStorage.getItem(appearanceStorageKey)).toBe("pearl");
  expect(fireEvent.wheel(gift()!, { deltaY: 100 })).toBe(false);
  const shortcut = vi.fn();
  window.addEventListener("keydown", shortcut);
  expect(fireEvent.keyDown(gift()!, { key: "Tab" })).toBe(false);
  expect(document.activeElement).toBe(
    screen.getByRole("button", { name: "拆开礼物" }),
  );
  fireEvent.keyDown(document.body, { key: "K", metaKey: true });
  fireEvent.keyDown(gift()!, { key: "Escape" });
  fireEvent.keyDown(gift()!, { key: "k", ctrlKey: true });
  window.removeEventListener("keydown", shortcut);
  expect(shortcut).not.toHaveBeenCalled();
  advance(10_000);
  expect(gift()).toBeTruthy();
  open();
  expect(localStorage.getItem(giftYearKey)).toBe("2026");
  advance(750);
  expect(gift()).toBeTruthy();
  open();
  advance(560);
  expect(gift()).toBeNull();
  expect(localStorage.getItem(giftYearKey)).toBe("2026");
  expect(screen.getByLabelText("草稿")).toBe(draft);
  expect(draft.value).toBe("编辑中");
  vi.setSystemTime(new Date(2026, 11, 25, 23, 59, 59));
  refresh();
  advance(1000);
  expect(root.dataset.appearance).toBe("pearl");
  expect(document.querySelector(".christmas-village")).toBeNull();
  expect(screen.getByLabelText("草稿")).toBe(draft);
  app.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it("拆礼动画中重启视为已经拆过，未点击退出则在当天再次出现", () => {
  vi.setSystemTime(date(25));
  const first = mount();
  expect(gift()).toBeTruthy();
  first.unmount();
  const second = mount();
  open();
  expect(gift()).toBeTruthy();
  second.unmount();
  mount();
  expect(gift()).toBeNull();
});

it("本机圣诞与排期业务日期不同时，节日色只标在 12 月 25 日", () => {
  const christmasStyles = readFileSync(
    new FileURL("./christmas.css", import.meta.url), "utf8",
  );
  vi.setSystemTime(date(25));
  boot();
  render(
    <>
      <style>{christmasStyles}</style>
      <div className="schedule-days">
        <div data-schedule-day="2026-12-25">
          <strong>12-25</strong>
        </div>
        <div className="today" data-schedule-day="2026-12-26">
          <strong>12-26</strong>
        </div>
      </div>
    </>,
  );
  const color = (label: string) =>
    getComputedStyle(screen.getByText(label)).color;
  expect(color("12-25")).toBe("rgb(255, 255, 255)");
  expect(color("12-26")).not.toBe(color("12-25"));
});

it("拆礼期间系统改为减少动效立即关闭开场并还原之前的输入焦点", () => {
  mount();
  const field = screen.getByLabelText("草稿");
  field.focus();
  vi.setSystemTime(date(25));
  refresh();
  fireEvent.keyDown(gift()!, { key: "Tab" });
  open();
  expect(gift()).toBeTruthy();
  Object.assign(reduce, { matches: true });
  act(() => {
    reduce.dispatchEvent(new Event("change"));
  });
  expect(gift()).toBeNull();
  expect(document.activeElement).toBe(field);
  advance(1800);
  expect(gift()).toBeNull();
});

it("圣诞当天首帧与挂载后均为雪境，沿用明暗模式，拆礼后跨启动和窗口去重", () => {
  vi.setSystemTime(date(25));
  localStorage.setItem(themeStorageKey, "dark");
  localStorage.setItem(giftYearKey, "2025");
  boot();
  expect(root.dataset.theme).toBe("dark");
  expect(root.dataset.appearance).toBe("christmas");
  expect(
    document.querySelector('meta[name="theme-color"]')?.getAttribute("content"),
  ).toBe("#071523");
  const first = mount();
  expect(gift()).toBeTruthy();
  first.unmount();
  const next = mount();
  expect(gift()).toBeTruthy();
  Object.assign(reduce, { matches: true });
  open();
  expect(gift()).toBeNull();
  next.unmount();
  mount();
  refresh();
  expect(gift()).toBeNull();
  expect(root.dataset.appearance).toBe("christmas");
  expect(localStorage.getItem(appearanceStorageKey)).toBeNull();
  vi.setSystemTime(new Date(2027, 11, 25, 10));
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(gift()).toBeTruthy();
  act(() => {
    window.dispatchEvent(
      new StorageEvent("storage", { key: giftYearKey, newValue: "2027" }),
    );
  });
  expect(gift()).toBeNull();
});

it("休眠跨节日后回到窗口重新判断，当天手动切换优先于自动风格且不影响下一年", () => {
  localStorage.setItem(appearanceStorageKey, "pearl");
  const first = mount();
  vi.setSystemTime(date(25));
  act(() => {
    window.dispatchEvent(new Event("pageshow"));
  });
  open();
  advance(1310);
  fireEvent.click(screen.getByText("暗黑"));
  expect(root.dataset.appearance).toBe("christmas");
  expect(localStorage.getItem(manualYearKey)).toBeNull();
  fireEvent.click(screen.getByText("经典"));
  expect(root.dataset.appearance).toBe("classic");
  expect(localStorage.getItem(manualYearKey)).toBe("2026");
  first.unmount();
  boot();
  expect(root.dataset.appearance).toBe("classic");
  mount();
  refresh();
  expect(gift()).toBeNull();
  expect(root.dataset.theme).toBe("dark");
  vi.setSystemTime(date(26));
  refresh();
  expect(root.dataset.appearance).toBe("classic");
  vi.setSystemTime(new Date(2027, 11, 25, 10));
  refresh();
  expect(root.dataset.appearance).toBe("christmas");
  expect(gift()).toBeTruthy();
});

it("平日可选雪境、跟随系统并重看礼物，不会提前消耗圣诞日领取机会", () => {
  const first = mount();
  fireEvent.click(screen.getByText("雪境"));
  expect(gift()).toBeNull();
  expect(localStorage.getItem(appearanceStorageKey)).toBe("christmas");
  expect(document.querySelector(".christmas-forest")).toBeTruthy();
  for (const matches of [true, false, true]) {
    Object.assign(dark, { matches });
    act(() => {
      dark.dispatchEvent(new Event("change"));
    });
    expect(root.dataset.theme).toBe(matches ? "dark" : "light");
    expect(root.hasAttribute("data-theme-switching")).toBe(true);
    advance(1);
    expect(root.hasAttribute("data-theme-switching")).toBe(false);
  }
  fireEvent.click(screen.getByText("重看"));
  open();
  advance(1310);
  expect(localStorage.getItem(giftYearKey)).toBeNull();
  first.unmount();
  boot();
  expect(root.dataset.appearance).toBe("christmas");
  mount();
  vi.setSystemTime(date(25));
  refresh();
  expect(gift()).toBeTruthy();
});

it("本机存储拒绝读写时仍可拆礼，切换主题和唤醒不会在同一会话中重复弹窗", () => {
  vi.setSystemTime(date(25));
  vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
    throw Error("denied");
  });
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
    throw Error("denied");
  });
  boot();
  mount();
  expect(gift()).toBeTruthy();
  open();
  advance(1310);
  fireEvent.click(screen.getByText("经典"));
  refresh();
  advance(60_000);
  expect(root.dataset.appearance).toBe("classic");
  expect(gift()).toBeNull();
});
