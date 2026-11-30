// @vitest-environment jsdom
import { createRef } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { getWorkflowActions } from "./api";
import { Workflow } from "./Workflow";
import type { WorkflowAction, WorkflowOptions } from "./types";

vi.mock("./api", () => ({ getWorkflowActions: vi.fn() }));
const item = { id: { project_key: "space", work_item_type_key: "issue", work_item_id: "dialog" }, name: "滚动与核对" };
afterEach(() => { cleanup(); localStorage.clear(); vi.resetAllMocks(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it.each([false, true])("节点弹窗保留加载反馈并衔接同一个表单，减少动态效果偏好=%s", async (reducedMotion) => {
  let resolveActions!: (value: WorkflowOptions) => void;
  vi.mocked(getWorkflowActions).mockImplementation(() => new Promise((resolve) => { resolveActions = resolve; }));
  vi.stubGlobal("matchMedia", vi.fn(() => ({
    matches: !reducedMotion, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  })));
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.dataset.workflowPhase === "loading" ? 224 : 420;
  });
  const close = vi.fn();
  const cancel = vi.fn();
  const animate = vi.fn(() => ({ cancel }));
  const trigger = document.createElement("button");
  const view = render(<Workflow item={item} available busy={false} submit={vi.fn()}
    scheduleNode={{ id: "n", name: "开发", dialog: { trigger, close } }} />);
  const dialog = screen.getByRole("dialog", { name: "开发 流程操作" });
  Object.defineProperty(dialog, "animate", { value: animate });
  expect(within(dialog).getByRole("status").textContent).toBe("正在读取可用动作…");
  expect(dialog.querySelector(".schedule-workflow-skeleton")?.getAttribute("aria-hidden")).toBe("true");
  expect(within(dialog).getByRole("button", { name: "关闭流程表单" })).toHaveProperty("disabled", false);

  await act(async () => resolveActions({ version: "v1", actions: [
    { id: "node:confirm:n", kind: "node", label: "完成节点", fields: [{ key: "notes", label: "说明", kind: "text", required: false }] },
  ] }));
  expect(screen.getByRole("dialog", { name: "开发 流程操作" })).toBe(dialog);
  expect(within(dialog).getByRole("textbox", { name: "说明" })).toBeTruthy();
  expect(within(dialog).queryByText("正在读取可用动作…")).toBeNull();
  if (reducedMotion) {
    expect(animate).not.toHaveBeenCalled();
  } else {
    expect(animate).toHaveBeenCalledExactlyOnceWith([{ height: "224px" }, { height: "420px" }], expect.any(Object));
  }
  view.unmount();
  expect(cancel).toHaveBeenCalledTimes(reducedMotion ? 0 : 1);
});

it.each(["state", "node", "schedule-node"] as const)("%s 的填写与核对统一在独立弹层，关闭不触发外层 Escape 并保留草稿", async (kind) => {
  const action: WorkflowAction = { id: kind === "state" ? "state:fix" : "node:confirm:n", kind: kind === "state" ? "state" : "node", label: "处理流程",
    fields: [{ key: "notes", label: "说明", kind: "text", required: false }] };
  vi.mocked(getWorkflowActions).mockResolvedValue({ version: "v1", actions: [action] });
  const outerEscape = vi.fn();
  const triggerRef = createRef<HTMLButtonElement>();
  const view = render(<div onKeyDown={outerEscape}>
    <button ref={triggerRef}>查看节点动作</button>
    <Workflow item={item} available busy={false} submit={vi.fn()}
      scheduleNode={kind === "schedule-node" ? { id: "n", name: "开发", triggerRef } : undefined} />
  </div>);
  const trigger = await screen.findByRole("button", { name: "处理流程" });
  fireEvent.click(trigger);
  const title = kind === "schedule-node" ? "开发 流程操作" : "流程操作";
  const dialog = screen.getByRole("dialog", { name: title });
  expect(view.container.contains(dialog)).toBe(false);
  expect(document.activeElement).toBe(within(dialog).getByRole("heading", { name: title }));
  fireEvent.change(within(dialog).getByRole("textbox", { name: "说明" }), { target: { value: "未提交的草稿" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "提交" }));
  expect(within(dialog).getByRole("region", { name: "提交前二次确认" }).textContent).toContain("未提交的草稿");
  expect(document.activeElement).toBe(within(dialog).getByRole("heading", { name: title }));
  fireEvent.keyDown(dialog, { key: "Escape" });
  expect(outerEscape).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(kind === "schedule-node" ? triggerRef.current : trigger);
  fireEvent.click(trigger);
  expect(screen.getByRole("textbox", { name: "说明" })).toHaveProperty("value", "未提交的草稿");
});

it("滚动区允许内部滚动，顶部、底部、短表单、标题与遮罩隔离背景，关闭后释放监听", async () => {
  vi.mocked(getWorkflowActions).mockResolvedValue({ version: "v1", actions: [{ id: "state:fix", kind: "state", label: "处理流程", fields: [] }] });
  const backgroundWheel = vi.fn();
  render(<div onWheel={backgroundWheel}><p>背景</p><Workflow item={item} available busy={false} submit={vi.fn()} /></div>);
  fireEvent.click(await screen.findByRole("button", { name: "处理流程" }));
  const dialog = screen.getByRole("dialog", { name: "流程操作" });
  const stage = dialog.querySelector<HTMLElement>(".workflow-stage")!;
  stage.style.overflowY = "auto";
  let height = 600;
  Object.defineProperties(stage, { clientHeight: { value: 200 }, scrollHeight: { get: () => height } });
  const wheel = (target: Element, deltaY: number) => {
    const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY });
    fireEvent(target, event);
    return event.defaultPrevented;
  };
  for (const [top, delta, blocked] of [[0, -40, true], [0, 40, false], [100, 40, false], [100, -40, false], [400, 40, true], [400, -40, false]] as const) {
    stage.scrollTop = top;
    expect(wheel(stage.querySelector("strong")!, delta)).toBe(blocked);
  }
  expect(wheel(within(dialog).getByRole("heading"), 40)).toBe(true);
  expect(wheel(dialog.parentElement!, 40)).toBe(true);
  height = 200;
  stage.scrollTop = 0;
  for (const delta of [40, 40, -40]) expect(wheel(stage, delta)).toBe(true);
  expect(backgroundWheel).not.toHaveBeenCalled();
  const backdrop = dialog.parentElement!;
  fireEvent.click(within(dialog).getByRole("button", { name: "关闭流程表单" }));
  expect(wheel(backdrop, 40)).toBe(false);
  expect(wheel(screen.getByText("背景"), 40)).toBe(false);
  expect(backgroundWheel).toHaveBeenCalledOnce();
});

it("从回滚下拉进入后关闭弹层将焦点还给回滚按钮", async () => {
  vi.mocked(getWorkflowActions).mockResolvedValue({ version: "v1", actions: ["a", "b"].map((node) => ({
    id: `node:rollback:${node}`, kind: "node", label: `回滚到${node}`, fields: [],
  })) });
  const user = userEvent.setup();
  render(<Workflow item={item} available busy={false} submit={vi.fn()} />);
  const trigger = await screen.findByRole("combobox", { name: "回滚节点" });
  await user.click(trigger);
  await user.click(screen.getByRole("option", { name: "回滚到a" }));
  await user.click(screen.getByRole("button", { name: "关闭流程表单" }));
  expect(document.activeElement).toBe(trigger);
});
