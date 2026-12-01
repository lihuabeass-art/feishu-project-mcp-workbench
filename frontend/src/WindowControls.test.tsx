// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { afterEach, expect, it, vi } from "vitest";
import { WindowControls } from "./WindowControls";

vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: vi.fn() }));

afterEach(cleanup);

it("窗口控件可操作，并根据窗口实际大小切换最大化和还原", async () => {
  const isMaximized = vi.fn().mockResolvedValue(false);
  vi.mocked(getCurrentWindow).mockReturnValue({ isMaximized } as unknown as ReturnType<typeof getCurrentWindow>);
  const action = vi.fn();
  const { unmount } = render(<WindowControls action={action} />);

  fireEvent.click(screen.getByRole("button", { name: "最小化窗口" }));
  fireEvent.click(screen.getByRole("button", { name: "最大化窗口" }));
  fireEvent.click(screen.getByRole("button", { name: "关闭窗口" }));
  expect(action.mock.calls).toEqual([["minimize"], ["togglemaximize"], ["close"]]);

  isMaximized.mockResolvedValue(true);
  fireEvent.resize(window);
  fireEvent.click(await screen.findByRole("button", { name: "还原窗口" }));
  expect(action).toHaveBeenLastCalledWith("togglemaximize");

  unmount();
  isMaximized.mockClear();
  fireEvent.resize(window);
  expect(isMaximized).not.toHaveBeenCalled();
});
