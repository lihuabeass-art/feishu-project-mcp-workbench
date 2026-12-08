// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { renderMyWork } from "./renderMyWork";
import * as scheduleApi from "./scheduleApi";
import { discoverSpaces, loadSnapshot, refreshWorkspaceCatalog, saveWorkSource, setWorkSourceEnabled, syncTodos } from "./api";
import * as scheduleApi from "./scheduleApi";
import type { CachedItem, CatalogRefresh, Snapshot, SpaceCatalog, SpaceDiscovery, SyncReport } from "./types";

vi.mock("./api", () => ({ desktop: true, discoverSpaces: vi.fn(), loadSnapshot: vi.fn(), refreshWorkspaceCatalog: vi.fn(),
  syncTodos: vi.fn(), checkConnection: vi.fn(), saveToken: vi.fn(), saveConnectionSettings: vi.fn(),
  refreshSourceTypes: vi.fn(), saveSourceTypes: vi.fn(), clearSourceTypes: vi.fn(), saveTypeOrder: vi.fn(),
  executeWorkflowAction: vi.fn(), cachedItemDetail: vi.fn(), refreshItemDetail: vi.fn(),
  removeWorkSource: vi.fn(), setWorkSourceEnabled: vi.fn(), saveWorkSource: vi.fn(), discoverSourceFields: vi.fn(),
}));
beforeEach(() => { vi.resetAllMocks(); localStorage.clear(); });
afterEach(cleanup);
const projects = ["应用平台", "医生平台", "患者平台"].map((name, i) => ({ field_key: "custom", id: String(i), name, type_key: "story" }));
const catalog: SpaceCatalog[] = [{ project_key: "space", name: "正式研发空间", simple_name: "alias", projects }];
function snapshot(): Snapshot {
  const items: CachedItem[] = [0,1].map((i) => ({
    id: { project_key: "space", work_item_type_key: "story", work_item_id: String(i) },
    source_ids: i === 0 ? ["todo", "stories"] : ["stories"],
    project_name: i === 0 ? "应用平台" : "另一空间名称", related_projects: [projects[i]], name: `需求${i}`,
    flow: { kind: "none", node_name: null, node_state_key: null, start_state_key_name: null, end_state_key_name: null },
    schedule: { start_raw: null, end_raw: null }, raw_json: "{}", identity_missing_flags: [],
    first_seen_at_ms: 1, last_seen_at_ms: 1, seen_count: 1,
  }));
  return { capabilities: { source_queries: true, workspace_catalog: true, workflow: false },
    items, total: 2, last_success: null, runs: [], credential_ready: true, credential_description: "已配置",
    config_path: "config", db_path: "db", workspace_catalog: [],
    sources: [{ id: "todo", kind: "personal_todo", enabled: true, executable: true, reason: null, action: "todo", todo_scope: "in_progress" },
      { id: "stories", builtin_key: "stories", kind: "work_item_type", enabled: true, executable: true, reason: null,
        action: null, todo_scope: null, project_key: "space", work_item_type_key: "story" }],
  };
}
async function choose(user: ReturnType<typeof userEvent.setup>, label: string, name: string) {
  await user.click(screen.getByRole("combobox", { name: label }));
  await user.click(screen.getByRole("option", { name }));
  await user.keyboard("{Escape}");
}
function report(incremental: boolean): SyncReport {
  return { status: "success", complete: true, items_upserted: 0, items_inserted: 0, items_updated: 0,
    items_rejected: 0, items_out_of_scope: 0, stop_reason: "empty_page",
    ...(incremental ? { patch: { added: [], modified: [], removed: [], updated_count: 0 } } : {}) };
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

it("切换空间复用缓存，主动刷新才读取当前空间", async () => {
  localStorage.setItem("fstodo.sync-policy.v1", JSON.stringify({ todo: { failures: 0, nextAt: 0 } }));
  const initial = snapshot();
  initial.capabilities!.incremental_sync = true;
  const items = [initial.items[0], {
    ...initial.items[1], name: "第二空间待办", source_ids: ["todo"],
    id: { ...initial.items[1].id, project_key: "other" },
  }];
  initial.items = items;
  initial.total = items.length;
  initial.sources = [initial.sources[0]];
  const other: SpaceCatalog = { project_key: "other", name: "另一可访问空间", simple_name: null, projects: [] };
  vi.mocked(loadSnapshot).mockResolvedValue(initial);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: [...catalog, other], warnings: [] });
  const request = deferred<SyncReport>();
  vi.mocked(syncTodos).mockResolvedValueOnce(report(true)).mockReturnValue(request.promise);
  const scheduleTargets = ["space", "other"].map((project, index) => ({
    id: project, title: index === 0 ? "第一空间排期" : "第二空间排期", nodeName: "开发",
    identity: { connection: "mock", project, type: "story", item: String(index), node: "n", scope: "personal" as const, owner: "me" },
    ownerId: "me", ownerIds: ["me"], sourceIds: [], projectName: project, typeName: "需求", nodeStatus: "doing",
    dates: { start: "", end: "" }, mine: true,
  }));
  const allSchedule: scheduleApi.ScheduleRead = { sessionId: "all-spaces", sources: [], people: [], targets: scheduleTargets,
    readAt: "", readAtMs: Date.now(), complete: true };
  const scopedSchedule = deferred<scheduleApi.ScheduleRead>();
  const schedule = vi.spyOn(scheduleApi, "loadScheduleSession")
    .mockImplementation(async (options) => options?.space ? scopedSchedule.promise : allSchedule);
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("第二空间待办");
  expect(screen.getByText("需求0")).toBeTruthy();
  await waitFor(() => expect(syncTodos).toHaveBeenNthCalledWith(1, "*", true, ["todo"]));
  expect(screen.getByRole("combobox", { name: "空间" }).textContent).toBe("全部空间");
  await user.click(screen.getByRole("combobox", { name: "空间" }));
  expect(screen.getByRole("option", { name: "正式研发空间" })).toBeTruthy();
  await user.click(screen.getByRole("option", { name: "另一可访问空间" }));
  await user.keyboard("{Escape}");
  expect(syncTodos).toHaveBeenCalledTimes(1);
  expect(screen.queryByText("需求0")).toBeNull();
  expect(screen.getByText("第二空间待办")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  await waitFor(() => expect(syncTodos).toHaveBeenNthCalledWith(2, "*", false, ["todo"], undefined, ["other"]));
  expect(screen.getByText("正在读取所选空间的事项…")).toBeTruthy();
  expect(screen.queryByText("需求0")).toBeNull();
  expect(screen.getByText("第二空间待办")).toBeTruthy();
  await act(async () => request.resolve(report(true)));
  await choose(user, "空间", "全部空间");
  expect(screen.getByText("需求0")).toBeTruthy();
  await choose(user, "空间", "另一可访问空间");
  expect(syncTodos).toHaveBeenCalledTimes(2);
  expect(screen.getByText("第二空间待办")).toBeTruthy();
  expect(saveWorkSource).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "事项安排" }));
  expect((await screen.findByRole("combobox", { name: "筛选空间" })).textContent).toBe("全部空间");
  expect(await screen.findByText("第一空间排期")).toBeTruthy();
  expect(schedule).toHaveBeenCalledWith({ includePeople: false });
  await user.click(screen.getByRole("combobox", { name: "筛选空间" }));
  expect(screen.getByRole("option", { name: "正式研发空间" })).toBeTruthy();
  await user.click(screen.getByRole("option", { name: "另一可访问空间" }));
  expect(schedule).toHaveBeenCalledTimes(1);
  expect(screen.queryByText("第一空间排期")).toBeNull();
  expect(screen.getByText("第二空间排期")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "重新读取" }));
  await waitFor(() => expect(schedule).toHaveBeenLastCalledWith({ includePeople: false, space: "other" }));
  expect(screen.getByText("第二空间排期")).toBeTruthy();
  await act(async () => scopedSchedule.resolve({ ...allSchedule, sessionId: "other-space", targets: [scheduleTargets[1]] }));
  await choose(user, "筛选空间", "全部空间");
  expect(await screen.findByText("第一空间排期")).toBeTruthy();
  expect(schedule).toHaveBeenCalledTimes(2);
  const lateSchedule = deferred<scheduleApi.ScheduleRead>();
  schedule.mockImplementation(async (options) => options?.space ? lateSchedule.promise : allSchedule);
  await choose(user, "筛选空间", "另一可访问空间");
  await user.click(screen.getByRole("button", { name: "重新读取" }));
  await waitFor(() => expect(schedule).toHaveBeenCalledTimes(3));
  await choose(user, "筛选空间", "全部空间");
  expect(screen.getByText("第一空间排期")).toBeTruthy();
  expect(screen.getByRole("button", { name: "重新读取" })).toBeTruthy();
  await act(async () => lateSchedule.reject({ kind: "timeout", message: "慢读取超时" }));
  expect(screen.queryByText(/读取事项安排失败/)).toBeNull();
  expect(screen.getByText("第一空间排期")).toBeTruthy();
  schedule.mockRestore();
});
it.each([true, false])(
  "无需待办直接发现空间，且可从旧凭证状态恢复（凭证：%s）", async (credentialReady) => {
  const initial = snapshot();
  initial.items = [];
  initial.total = 0;
  initial.credential_ready = credentialReady;
  initial.sources[0].enabled = false;
  initial.sources[0].executable = false;
  initial.sources[1].project_key = null;
  initial.sources[1].executable = false;
  vi.mocked(loadSnapshot).mockResolvedValue(initial);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: [], warnings: [] });
  const found = deferred<SpaceDiscovery>();
  vi.mocked(discoverSpaces).mockReturnValue(found.promise);
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByRole("combobox", { name: "显示来源" });
  if (credentialReady) await waitFor(() => expect(refreshWorkspaceCatalog).toHaveBeenCalledOnce());
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  expect(screen.getByRole("combobox", { name: "来源空间" })).toBeTruthy();
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "");
  await user.type(screen.getByLabelText("来源空间标识"), "draft-space");
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  expect(discoverSpaces).toHaveBeenCalledOnce();
  expect(syncTodos).not.toHaveBeenCalled();
  const next = { ...initial, workspace_catalog: catalog, credential_ready: true };
  vi.mocked(loadSnapshot).mockResolvedValue(next);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  await act(async () => found.resolve({ spaces: catalog, has_remote_spaces: true }));
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "draft-space");
  await user.click(screen.getByRole("combobox", { name: "来源空间" }));
  await user.click(await screen.findByRole("option", { name: "正式研发空间 space" }));
  await user.click(screen.getByRole("button", { name: "保存工作来源" }));
  await waitFor(() => expect(saveWorkSource).toHaveBeenCalledWith(expect.objectContaining({
    builtin_key: "issues", project_key: "space",
  })));
});

it.each([
  ["credential", "暂时无法读取本机凭证，请允许系统凭证访问后重试，或在连接设置中检查 Token"],
  ["auth", "连接凭证已失效，请在连接设置中更新 Token"],
  ["permission", "没有读取权限，请检查账号在原软件中的访问权限"],
])("空间发现保留来源恢复指引、旧候选和草稿，修复后可在原表单重试（%s）", async (kind, message) => {
  const initial = snapshot();
  initial.capabilities!.incremental_sync = true;
  initial.credential_ready = false;
  initial.workspace_catalog = catalog;
  vi.mocked(loadSnapshot).mockResolvedValue(initial);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  vi.mocked(discoverSpaces).mockRejectedValueOnce({ kind, message: "RPCError private" }).mockResolvedValueOnce({ spaces: catalog, has_remote_spaces: true });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByRole("combobox", { name: "显示来源" });
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.type(screen.getByLabelText("来源空间标识"), "draft-space");
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  expect(await screen.findByText(`空间发现未完成：${message}。已保留当前填写内容。`)).toBeTruthy();
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "draft-space");
  expect(document.body.textContent).not.toMatch(/RPCError private/);
  await user.click(screen.getByRole("combobox", { name: "来源空间" }));
  expect(screen.getByRole("option", { name: "正式研发空间 space" })).toBeTruthy();
  await user.keyboard("{Escape}");
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  await waitFor(() => expect(screen.queryByText(/空间发现未完成：/)).toBeNull());
  expect(discoverSpaces).toHaveBeenCalledTimes(2);
  expect(syncTodos).not.toHaveBeenCalled();
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "draft-space");
});

it("远端空结果提示后仍可手动填写并保存空间", async () => {
  const initial = snapshot();
  initial.items = [];
  initial.total = 0;
  initial.workspace_catalog = [];
  initial.sources[0].enabled = false;
  initial.sources[0].executable = false;
  initial.sources[1].project_key = null;
  initial.sources[1].executable = false;
  vi.mocked(loadSnapshot).mockResolvedValue(initial);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: [], warnings: [] });
  vi.mocked(discoverSpaces).mockResolvedValue({ spaces: [], has_remote_spaces: false });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByRole("combobox", { name: "显示来源" });
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  expect(await screen.findByText(/本次没有发现可访问的空间/)).toBeTruthy();
  await user.type(screen.getByLabelText("来源空间标识"), "manual-space");
  await user.click(screen.getByRole("button", { name: "保存工作来源" }));
  await waitFor(() => expect(saveWorkSource).toHaveBeenCalledWith(expect.objectContaining({
    builtin_key: "issues", project_key: "manual-space",
  })));
  expect(syncTodos).not.toHaveBeenCalled();
});

it("发现空间会补充已有候选并保留手填草稿", async () => {
  const initial = snapshot();
  initial.workspace_catalog = [{ project_key: "cached-space", name: "上次成功目录", simple_name: null, projects: [] }];
  vi.mocked(loadSnapshot).mockResolvedValue(initial);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: initial.workspace_catalog, warnings: [] });
  const discovered: SpaceCatalog = { project_key: "new-space", name: "新发现空间", simple_name: null, projects: [] };
  vi.mocked(discoverSpaces).mockResolvedValue({ spaces: [...initial.workspace_catalog, discovered], has_remote_spaces: true });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByRole("combobox", { name: "显示来源" });
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.type(screen.getByLabelText("来源空间标识"), "draft-space");
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "draft-space");
  await user.click(screen.getByRole("combobox", { name: "来源空间" }));
  expect(screen.getByRole("option", { name: "上次成功目录 cached-space" })).toBeTruthy();
  await user.click(screen.getByRole("option", { name: "新发现空间 new-space" }));
  await user.click(screen.getByRole("button", { name: "保存工作来源" }));
  await waitFor(() => expect(saveWorkSource).toHaveBeenCalledWith(expect.objectContaining({
    builtin_key: "issues", project_key: "new-space",
  })));
});

it("空间发现读取失败在表单说明原因，保留草稿并允许重试", async () => {
  vi.mocked(loadSnapshot).mockResolvedValue(snapshot());
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  vi.mocked(discoverSpaces).mockRejectedValue({ kind: "connection", message: "RPCError secret; log_id: private-log" });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByRole("combobox", { name: "显示来源" });
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.type(screen.getByLabelText("来源空间标识"), "draft-space");
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  expect(await screen.findByText(/空间发现未完成：暂时无法连接服务/)).toBeTruthy();
  expect(screen.getByLabelText("来源空间标识")).toHaveProperty("value", "draft-space");
  expect(screen.getByRole("button", { name: "发现空间" })).toHaveProperty("disabled", false);
  expect(document.body.textContent).not.toMatch(/RPCError|private-log/);
  expect(saveWorkSource).not.toHaveBeenCalled();
});

it("发现空间成功不清除已有的项目目录失败提示", async () => {
  vi.mocked(loadSnapshot).mockResolvedValue(snapshot());
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: ["项目目录失败"], warning_kinds: ["permission"] });
  vi.mocked(discoverSpaces).mockResolvedValue({ spaces: catalog, has_remote_spaces: true });
  const user = userEvent.setup();
  renderMyWork();
  expect(await screen.findByText(/空间与项目目录未刷新/)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  await waitFor(() => expect(discoverSpaces).toHaveBeenCalledOnce());
  expect(screen.getAllByText(/空间与项目目录未刷新/).length).toBeGreaterThan(0);
});

it("较早的手动发现结果不能覆盖后续刷新取得的空间目录", async () => {
  const data = snapshot();
  data.capabilities!.incremental_sync = true;
  vi.mocked(loadSnapshot).mockResolvedValue(data);
  const recent: SpaceCatalog[] = [{ ...catalog[0], name: "刷新后的空间" }];
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValueOnce({ spaces: catalog, warnings: [] })
    .mockResolvedValue({ spaces: recent, warnings: [] });
  const pending = deferred<SpaceDiscovery>();
  vi.mocked(discoverSpaces).mockReturnValue(pending.promise);
  vi.mocked(syncTodos).mockResolvedValue(report(true));
  const user = userEvent.setup();
  renderMyWork();
  expect(await screen.findAllByText("空间：正式研发空间")).toHaveLength(2);
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  await user.click(screen.getByRole("button", { name: /我的工作/ }));
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  expect(await screen.findAllByText("空间：刷新后的空间")).toHaveLength(2);
  await act(async () => pending.resolve({ spaces: catalog, has_remote_spaces: true }));
  expect(screen.getAllByText("空间：刷新后的空间")).toHaveLength(2);
});

it("较早的快照回读不能覆盖手动发现的空间", async () => {
  const initial = snapshot();
  const oldSnapshot = deferred<Snapshot>();
  vi.mocked(loadSnapshot).mockResolvedValueOnce(initial).mockReturnValue(oldSnapshot.promise);
  const laterCatalog = deferred<CatalogRefresh>();
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValueOnce({ spaces: [], warnings: [] }).mockReturnValue(laterCatalog.promise);
  vi.mocked(setWorkSourceEnabled).mockResolvedValue(undefined);
  const found: SpaceCatalog = { project_key: "new-space", name: "新发现的空间", simple_name: null, projects: [] };
  vi.mocked(discoverSpaces).mockResolvedValue({ spaces: [found], has_remote_spaces: true });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("switch", { name: "启用todo" }));
  await waitFor(() => expect(loadSnapshot).toHaveBeenCalledTimes(2));
  await user.click(screen.getByRole("button", { name: /我的工作/ }));
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("button", { name: "添加内置来源" }));
  await user.click(screen.getByRole("button", { name: "添加我参与的缺陷" }));
  await user.click(screen.getByRole("button", { name: "发现空间" }));
  await user.click(screen.getByRole("combobox", { name: "来源空间" }));
  expect(await screen.findByRole("option", { name: "新发现的空间 new-space" })).toBeTruthy();
  await user.keyboard("{Escape}");
  await act(async () => oldSnapshot.resolve(initial));
  await user.click(screen.getByRole("combobox", { name: "来源空间" }));
  expect(screen.getByRole("option", { name: "新发现的空间 new-space" })).toBeTruthy();
});

it("较早的快照回读不能覆盖自动刷新取得的空间目录", async () => {
  const initial = snapshot();
  initial.capabilities!.incremental_sync = true;
  const oldSnapshot = deferred<Snapshot>();
  vi.mocked(loadSnapshot).mockResolvedValueOnce(initial).mockReturnValue(oldSnapshot.promise);
  const latest: SpaceCatalog[] = [{ ...catalog[0], name: "自动刷新的空间" }];
  const laterCatalog = deferred<CatalogRefresh>();
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValueOnce({ spaces: catalog, warnings: [] })
    .mockResolvedValueOnce({ spaces: latest, warnings: [] }).mockReturnValue(laterCatalog.promise);
  vi.mocked(setWorkSourceEnabled).mockResolvedValue(undefined);
  vi.mocked(syncTodos).mockResolvedValue(report(true));
  const user = userEvent.setup();
  renderMyWork();
  expect(await screen.findAllByText("空间：正式研发空间")).toHaveLength(2);
  await user.click(screen.getByRole("button", { name: "工作来源" }));
  await user.click(screen.getByRole("switch", { name: "启用todo" }));
  await waitFor(() => expect(loadSnapshot).toHaveBeenCalledTimes(2));
  await user.click(screen.getByRole("button", { name: /我的工作/ }));
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  expect(await screen.findAllByText("空间：自动刷新的空间")).toHaveLength(2);
  await act(async () => oldSnapshot.resolve(initial));
  expect(screen.getAllByText("空间：自动刷新的空间")).toHaveLength(2);
});
it("全部来源的重叠事项只出现一次，空间统一命名，所属项目仅显示有工作的候选", async () => {
  vi.mocked(loadSnapshot).mockResolvedValue(snapshot());
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  const user = userEvent.setup();
  renderMyWork();
  await waitFor(() => expect(refreshWorkspaceCatalog).toHaveBeenCalledOnce());
  const list = screen.getByRole("region", { name: "工作清单" });
  expect(within(list).getAllByText("需求0")).toHaveLength(1);
  expect(await within(list).findAllByText("空间：正式研发空间")).toHaveLength(2);
  await choose(user, "空间", "正式研发空间");
  await choose(user, "所属项目", "医生平台");
  expect(within(list).queryByText("需求0")).toBeNull();
  expect(within(list).getByText("需求1")).toBeTruthy();
  await user.click(screen.getByRole("combobox", { name: "所属项目" }));
  expect(screen.queryByRole("option", { name: "患者平台" })).toBeNull();
  await user.keyboard("{Escape}");
  await user.click(within(list).getAllByRole("button", { name: "清除筛选" })[0]);
  expect(within(list).getByText("需求0")).toBeTruthy();
  expect(within(list).getByText("需求1")).toBeTruthy();
});
it("项目筛选支持连续多选、再次点击取消及全部清空", async () => {
  vi.mocked(loadSnapshot).mockResolvedValue({ ...snapshot(), workspace_catalog: catalog });
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  const user = userEvent.setup();
  renderMyWork();
  const list = await screen.findByRole("region", { name: "工作清单" });
  await within(list).findByText("需求0");
  await user.click(screen.getByRole("combobox", { name: "所属项目" }));
  await user.click(screen.getByRole("option", { name: "应用平台" }));
  expect(within(list).queryByText("需求1")).toBeNull();
  await user.click(screen.getByRole("option", { name: "医生平台" }));
  expect(within(list).getByText("需求0")).toBeTruthy();
  expect(within(list).getByText("需求1")).toBeTruthy();
  await user.click(screen.getByRole("option", { name: "应用平台" }));
  expect(within(list).queryByText("需求0")).toBeNull();
  await user.click(screen.getByRole("option", { name: "医生平台" }));
  expect(within(list).getByText("需求0")).toBeTruthy();
  expect(within(list).getByText("需求1")).toBeTruthy();
  expect(screen.queryByRole("option", { name: "患者平台" })).toBeNull();
  await user.click(screen.getByRole("option", { name: "全部项目" }));
  expect(within(list).getByText("需求0")).toBeTruthy();
});
it.each([false, true])("目录刷新失败时保留筛选，通过统一入口重试（增量：%s）", async (incremental) => {
  const data = snapshot();
  data.capabilities!.incremental_sync = incremental;
  vi.mocked(loadSnapshot).mockResolvedValue({ ...data, workspace_catalog: catalog });
  vi.mocked(refreshWorkspaceCatalog).mockRejectedValueOnce({ kind: "connection", message: "RPCError: timeout; https://service.example.invalid; log_id: example-log" })
    .mockResolvedValue({ spaces: catalog, warnings: [] });
  vi.mocked(syncTodos).mockResolvedValue(report(incremental));
  const user = userEvent.setup();
  renderMyWork();
  expect(await screen.findByText(/空间与项目目录未刷新/)).toBeTruthy();
  expect(screen.getByText(/空间与项目目录未刷新/).textContent).toContain("暂时无法连接服务");
  expect(document.body.textContent).not.toMatch(/RPCError|service\.example|log_id|example-log/);
  await choose(user, "所属项目", "医生平台");
  expect(screen.queryByRole("button", { name: "刷新空间与项目" })).toBeNull();
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  await waitFor(() => expect(screen.queryByText(/空间与项目目录未刷新/)).toBeNull());
  expect(refreshWorkspaceCatalog).toHaveBeenCalledTimes(2);
  expect(syncTodos).toHaveBeenCalledOnce();
  expect(screen.getByRole("combobox", { name: "所属项目" }).textContent).toBe("医生平台");
});

it.each([
  ["tool", "服务暂时无法完成读取，请稍后重试"],
  ["auth", "连接凭证已失效，请在连接设置中更新 Token"],
  ["permission", "没有读取权限，请检查账号在原软件中的访问权限"],
  [undefined, "暂时无法获取最新信息，请稍后重试"],
])("目录部分失败只显示分类提示并保留筛选（类别：%s）", async (kind, message) => {
  vi.mocked(loadSnapshot).mockResolvedValue({ ...snapshot(), workspace_catalog: catalog });
  const directory = deferred<CatalogRefresh>();
  vi.mocked(refreshWorkspaceCatalog).mockReturnValue(directory.promise);
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  await choose(user, "所属项目", "医生平台");
  const diagnostic = "空间 sample-space 的项目选项未刷新：RPCError search_by_mql https://search.example.invalid; log_id: example-log";
  await act(async () => directory.resolve({ spaces: catalog, warnings: [diagnostic, diagnostic],
    ...(kind ? { warning_kinds: [kind, kind] } : {}),
  }));
  const hint = screen.getByText(/空间与项目目录未刷新/);
  expect(hint.textContent).toBe(`空间与项目目录未刷新，已保留现有内容：${message}。`);
  expect(document.body.textContent).not.toMatch(/sample-space|RPCError|search_by_mql|search\.example|log_id|example-log/);
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByRole("combobox", { name: "所属项目" }).textContent).toBe("医生平台");
  expect(within(screen.getByRole("region", { name: "工作清单" })).getByText("需求1")).toBeTruthy();
});

it("目录失败提示统一显示在页面顶部横幅，可关闭且事项安排不重复渲染", async () => {
  vi.mocked(loadSnapshot).mockResolvedValue({ ...snapshot(), workspace_catalog: catalog });
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({
    spaces: catalog, warnings: ["timeout"], warning_kinds: ["tool"],
  });
  const emptySchedule: scheduleApi.ScheduleRead = {
    sessionId: "all-spaces", sources: [], people: [], targets: [], readAt: "", readAtMs: Date.now(), complete: true,
  };
  const schedule = vi.spyOn(scheduleApi, "loadScheduleSession").mockResolvedValue(emptySchedule);
  const user = userEvent.setup();
  renderMyWork();
  const message = await screen.findByText(/空间与项目目录未刷新/);
  const banner = message.closest(".banner.warning");
  expect(banner).toBeTruthy();
  expect(banner?.getAttribute("role")).toBe("status");
  expect(message.closest(".work-panel-header")).toBeNull();
  expect(screen.queryByRole("button", { name: "重试空间目录" })).toBeNull();

  await user.click(screen.getByRole("button", { name: "事项安排" }));
  expect(await screen.findByRole("button", { name: "重试空间目录" })).toBeTruthy();
  expect(screen.getAllByText(/空间与项目目录未刷新/)).toHaveLength(1);
  expect(screen.getByText(/空间与项目目录未刷新/).closest(".banner.warning")).toBeTruthy();

  await user.click(screen.getByRole("button", { name: "关闭空间与项目目录提示" }));
  expect(screen.queryByText(/空间与项目目录未刷新/)).toBeNull();

  await user.click(screen.getByRole("button", { name: /我的工作/ }));
  expect(screen.queryByText(/空间与项目目录未刷新/)).toBeNull();

  vi.mocked(syncTodos).mockResolvedValue(report(false));
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  expect(await screen.findByText(/空间与项目目录未刷新/)).toBeTruthy();
  schedule.mockRestore();
});

it.each([false, true])("目录自动读取未完成时立即刷新复用请求，连续点击不重复同步（增量：%s）", async (incremental) => {
  const data = snapshot();
  data.capabilities!.incremental_sync = incremental;
  vi.mocked(loadSnapshot).mockResolvedValue({ ...data, workspace_catalog: catalog });
  const directory = deferred<CatalogRefresh>();
  const sync = deferred<SyncReport>();
  vi.mocked(refreshWorkspaceCatalog).mockReturnValue(directory.promise);
  vi.mocked(syncTodos).mockReturnValue(sync.promise);
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  await choose(user, "所属项目", "医生平台");
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  fireEvent.click(screen.getByRole("button", { name: "正在同步" }));
  fireEvent.click(screen.getByRole("button", { name: "正在同步" }));
  await act(async () => sync.resolve(report(incremental)));
  expect(syncTodos).toHaveBeenCalledOnce();
  expect(refreshWorkspaceCatalog).toHaveBeenCalledOnce();
  const renamed = catalog.map((space) => ({ ...space, name: "更新后的研发空间" }));
  await act(async () => directory.resolve({ spaces: renamed, warnings: [] }));
  await choose(user, "所属项目", "医生平台");
  await choose(user, "所属项目", "应用平台");
  expect(screen.getByText("空间：更新后的研发空间")).toBeTruthy();
});

it("同步发现新空间后读取新目录，旧范围的迟到结果不会覆盖新目录", async () => {
  const data = snapshot();
  data.capabilities!.incremental_sync = true;
  vi.mocked(loadSnapshot).mockResolvedValue(data);
  const oldDirectory = deferred<CatalogRefresh>();
  const newSpace: SpaceCatalog = { project_key: "new-space", name: "新空间", simple_name: null, projects: [] };
  vi.mocked(refreshWorkspaceCatalog).mockReturnValueOnce(oldDirectory.promise)
    .mockResolvedValue({ spaces: [...catalog, newSpace], warnings: [] });
  const added = { ...data.items[0], name: "新空间事项", id: { ...data.items[0].id, project_key: "new-space" } };
  vi.mocked(syncTodos).mockResolvedValue({ ...report(true), patch: { added: [added], modified: [], removed: [] } });
  const user = userEvent.setup();
  renderMyWork();
  await user.click(await screen.findByRole("button", { name: "立即刷新" }));
  expect(await screen.findByText("空间：新空间")).toBeTruthy();
  expect(refreshWorkspaceCatalog).toHaveBeenCalledTimes(2);
  await act(async () => oldDirectory.resolve({ spaces: catalog, warnings: [] }));
  expect(screen.getByText("空间：新空间")).toBeTruthy();
});

it.each([false, true])("两种模式都显示空间目录，所属项目仍来自工作记录（清单模式：%s）", async (compact) => {
  const data = snapshot();
  data.items = data.items.slice(0, 1);
  data.total = 1;
  const directory = [...catalog, { project_key: "empty", name: "没有工作的空间", simple_name: null, projects }];
  vi.mocked(loadSnapshot).mockResolvedValue({ ...data, workspace_catalog: directory });
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: directory, warnings: [] });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  if (compact) {
    await user.click(screen.getByRole("button", { name: "切换到清单模式" }));
    await user.click(screen.getByRole("button", { name: "清单筛选" }));
  }
  await user.click(screen.getByRole("combobox", { name: compact ? "清单空间" : "空间" }));
  expect(screen.getAllByRole("option").map((option) => option.textContent)).toEqual(["全部空间", "没有工作的空间", "正式研发空间"]);
  await user.keyboard("{Escape}");
  await user.click(screen.getByRole("combobox", { name: compact ? "清单所属项目" : "所属项目" }));
  expect(screen.getAllByRole("option").map((option) => option.textContent)).toEqual(["全部项目", "应用平台"]);
});

it("同步移除已选项目的最后一条工作后保留可取消条件，取消后隐藏空项目", async () => {
  const data = snapshot();
  data.capabilities!.incremental_sync = true;
  vi.mocked(loadSnapshot).mockResolvedValue({ ...data, workspace_catalog: catalog });
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  vi.mocked(syncTodos).mockResolvedValue({ ...report(true), patch: { added: [], modified: [], removed: [data.items[1].id] } });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  await choose(user, "所属项目", "医生平台");
  await user.click(screen.getByRole("button", { name: "立即刷新" }));
  await screen.findByText("没有匹配的工作");
  expect(screen.getByRole("combobox", { name: "所属项目" }).textContent).toBe("医生平台");
  await choose(user, "所属项目", "医生平台");
  expect(screen.getByText("需求0")).toBeTruthy();
  await user.click(screen.getByRole("combobox", { name: "所属项目" }));
  expect(screen.queryByRole("option", { name: "医生平台" })).toBeNull();
});

it("目录不可用且同项目缓存名称不同时，两种模式使用同一份候选", async () => {
  const data = snapshot();
  data.capabilities!.workspace_catalog = false;
  data.items = data.items.map((entry, index) => ({ ...entry, updated_at_ms: index + 1,
    related_projects: [{ ...projects[0], name: index === 0 ? "旧项目名" : "新项目名" }] }));
  vi.mocked(loadSnapshot).mockResolvedValue(data);
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  await user.click(screen.getByRole("combobox", { name: "所属项目" }));
  const options = screen.getAllByRole("option").map((option) => option.textContent);
  expect(options).toHaveLength(2);
  await user.keyboard("{Escape}");
  await user.click(screen.getByRole("button", { name: "切换到清单模式" }));
  await user.click(screen.getByRole("button", { name: "清单筛选" }));
  await user.click(screen.getByRole("combobox", { name: "清单所属项目" }));
  expect(screen.getAllByRole("option").map((option) => option.textContent)).toEqual(options);
});

it.each([false, true])("流程候选随搜索联动，零结果已选条件仍可取消（清单模式：%s）", async (compact) => {
  const data = snapshot();
  data.items[0].flow.kind = "node";
  data.items[1].flow.kind = "state";
  vi.mocked(loadSnapshot).mockResolvedValue(data);
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  if (compact) {
    await user.click(screen.getByRole("button", { name: "切换到清单模式" }));
    await user.click(screen.getByRole("button", { name: "清单筛选" }));
    await user.click(screen.getByText("更多条件"));
  }
  const flow = compact ? "清单流程类型" : "流程类型";
  const search = screen.getByRole("textbox", { name: compact ? "清单搜索工作" : "搜索工作" });
  await user.type(search, "需求0");
  await user.click(screen.getByRole("combobox", { name: flow }));
  expect(screen.getAllByRole("option").map((option) => option.textContent)).toEqual(["全部流程类型", "节点流"]);
  await user.click(screen.getByRole("option", { name: "节点流" }));
  await user.keyboard("{Escape}");
  await user.clear(search);
  await user.type(search, "需求1");
  await user.click(screen.getByRole("combobox", { name: flow }));
  expect(screen.getAllByRole("option").map((option) => option.textContent))
    .toEqual(["全部流程类型", "状态流", "节点流"]);
  await user.click(screen.getByRole("option", { name: "节点流" }));
  expect(screen.queryByRole("option", { name: "节点流" })).toBeNull();
  await user.keyboard("{Escape}");
  expect(within(screen.getByRole("region", { name: "工作清单" })).getByText("需求1")).toBeTruthy();
});

it.each([false, true])("调整上层筛选清理下层条件的规则一致（清单模式：%s）", async (compact) => {
  const data = snapshot();
  data.items[0].flow.kind = "node";
  data.items[1].flow.kind = "state";
  vi.mocked(loadSnapshot).mockResolvedValue({ ...data, workspace_catalog: catalog });
  vi.mocked(refreshWorkspaceCatalog).mockResolvedValue({ spaces: catalog, warnings: [] });
  const user = userEvent.setup();
  renderMyWork();
  await screen.findByText("需求0");
  if (compact) {
    await user.click(screen.getByRole("button", { name: "切换到清单模式" }));
    await user.click(screen.getByRole("button", { name: "清单筛选" }));
    await user.click(screen.getByText("更多条件"));
  }
  const flow = compact ? "清单流程类型" : "流程类型";
  const space = compact ? "清单空间" : "空间";
  const project = compact ? "清单所属项目" : "所属项目";
  await choose(user, flow, "状态流");
  await choose(user, space, "正式研发空间");
  expect(screen.getByRole("combobox", { name: flow }).textContent).toBe("全部流程类型");
  await choose(user, project, "医生平台");
  await choose(user, flow, "状态流");
  await choose(user, project, "全部项目");
  expect(screen.getByRole("combobox", { name: flow }).textContent).toBe("全部流程类型");
  const list = screen.getByRole("region", { name: "工作清单" });
  expect(within(list).getByText("需求0")).toBeTruthy();
  expect(within(list).getByText("需求1")).toBeTruthy();
});
