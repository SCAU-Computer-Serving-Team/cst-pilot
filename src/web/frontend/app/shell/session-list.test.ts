import assert from "node:assert/strict";
import { test } from "node:test";
import {
	activeChatSessionIdFromPath,
	createCompletedUnreadSnapshot,
	displaySessionTitle,
	filterRecentSessions,
	groupSessions,
	markCompletedSessionRead,
	orderedSessions,
	RECENT_SESSION_LIMIT,
	reconcileCompletedUnread,
} from "./session-list.ts";

test("会话按更新时间倒序，同时间保持顺序，不改动来源", () => {
	const rows = [
		{ id: "old", updatedAt: "2026-10-01T00:00:00Z" },
		{ id: "new", updatedAt: "2026-10-30T00:00:00Z" },
		{ id: "tie", updatedAt: "2026-10-30T00:00:00Z" },
		{ id: "missing" },
		{ id: "invalid", updatedAt: "invalid" },
	];
	assert.deepEqual(
		orderedSessions(rows).map((row) => row.id),
		["new", "tie", "old", "missing", "invalid"],
	);
	assert.equal(rows[0].id, "old");
	assert.deepEqual(orderedSessions([]), []);
});

test("最近二十项与完整列表使用相同次序，保留更早会话", () => {
	const rows = Array.from({ length: 25 }, (_, index) => ({
		id: String(index),
		updatedAt: new Date(2020, 0, index + 1).toISOString(),
	}));
	const ordered = orderedSessions(rows);
	assert.equal(RECENT_SESSION_LIMIT, 20);
	assert.equal(ordered.length, 25);
	assert.deepEqual(
		ordered.slice(0, RECENT_SESSION_LIMIT).map((row) => row.id),
		Array.from({ length: 20 }, (_, index) => String(24 - index)),
	);
});

test("全部会话按本地自然日分为互斥四组，保持倒序且每条只出现一次", () => {
	const now = new Date(2026, 10, 3, 12);
	const at = (offset: number, hour = 0) => new Date(2026, 10, 3 + offset, hour).toISOString();
	const rows = [
		{ id: "month-start", updatedAt: at(-29) },
		{ id: "today", updatedAt: at(0, 1) },
		{ id: "week-start", updatedAt: at(-6) },
		{ id: "yesterday", updatedAt: at(-1, 23) },
		{ id: "month", updatedAt: at(-7, 23) },
		{ id: "old", updatedAt: at(-30, 23) },
		{ id: "invalid", updatedAt: "invalid" },
		{ id: "missing" },
	];
	const groups = groupSessions(rows, now);
	assert.deepEqual(
		groups.map((group) => [group.label, group.sessions.map((row) => row.id)]),
		[
			["今天", ["today"]],
			["最近一周", ["yesterday", "week-start"]],
			["最近一个月", ["month", "month-start"]],
			["更早", ["old", "invalid", "missing"]],
		],
	);
	assert.equal(new Set(groups.flatMap((group) => group.sessions.map((row) => row.id))).size, rows.length);
	assert.equal(rows[0].id, "month-start", "不修改来源数组");
	assert.deepEqual(groupSessions([], now), [], "空列表不显示空分组");
	assert.equal(groupSessions([rows[1]], now).length, 1, "仅显示非空分组");
});

test("侧栏搜索按更新时间倒序、忽略大小写匹配空标题为新对话并限制上限", () => {
	const rows = [
		{ id: "a", title: "C 盘空间异常排查", updatedAt: "2026-10-01T00:00:00Z" },
		{ id: "b", title: "WiFi 断连诊断", updatedAt: "2026-10-05T00:00:00Z" },
		{ id: "c", title: "   ", updatedAt: "2026-10-03T00:00:00Z" },
		{ id: "d", title: "wifi 密码重置", updatedAt: "2026-10-04T00:00:00Z" },
	];
	assert.deepEqual(
		filterRecentSessions(rows, "  WIFI ").map((row) => row.id),
		["b", "d"],
	);
	assert.deepEqual(
		filterRecentSessions(rows, "新对话").map((row) => row.id),
		["c"],
	);
	assert.deepEqual(
		filterRecentSessions(rows, "", 2).map((row) => row.id),
		["b", "d"],
	);
});

test("displaySessionTitle 兼容缺省、null 与空白标题且不抛异常", () => {
	assert.equal(displaySessionTitle(undefined), "新对话");
	assert.equal(displaySessionTitle(null), "新对话");
	assert.equal(displaySessionTitle(""), "新对话");
	assert.equal(displaySessionTitle("   "), "新对话");
	assert.equal(displaySessionTitle("  磁盘清理排查  "), "磁盘清理排查");
});

test("后台会话从运行中变为完成时记入未读集合，当前会话、重跑与删除均不误标", () => {
	assert.equal(activeChatSessionIdFromPath("/s/abc"), "abc");
	assert.equal(activeChatSessionIdFromPath("/s/abc/"), "abc");
	assert.equal(activeChatSessionIdFromPath("/s/%E4/"), "%E4");
	assert.equal(activeChatSessionIdFromPath("/s/abc/tree"), null);
	assert.equal(activeChatSessionIdFromPath("/s/abc/export"), null);
	assert.equal(activeChatSessionIdFromPath("/"), null);

	let snap = createCompletedUnreadSnapshot();
	snap = reconcileCompletedUnread(
		snap,
		[
			{ id: "s1", running: false },
			{ id: "s2", running: true },
			{ id: "s3", running: true },
		],
		"s3",
	);
	assert.deepEqual([...snap.unreadIds], []);

	// s2 在后台完成 -> 记入未读；s3 为当前正文会话 -> 不记入未读
	snap = reconcileCompletedUnread(
		snap,
		[
			{ id: "s1", running: false },
			{ id: "s2", running: false },
			{ id: "s3", running: false },
		],
		"s3",
	);
	assert.deepEqual([...snap.unreadIds], ["s2"]);

	// 再次相同快照保持引用稳定
	const same = reconcileCompletedUnread(
		snap,
		[
			{ id: "s1", running: false },
			{ id: "s2", running: false },
			{ id: "s3", running: false },
		],
		"s3",
	);
	assert.equal(same, snap);

	// 切入 s2 或主动标记已读后立即清除
	const readSnap = markCompletedSessionRead(snap, "s2");
	assert.deepEqual([...readSnap.unreadIds], []);

	// 未读会话重新进入运行中时清除未读，再次在后台完成后重新点亮，删除时回收
	snap = reconcileCompletedUnread(
		snap,
		[
			{ id: "s1", running: false },
			{ id: "s2", running: true },
		],
		null,
	);
	assert.deepEqual([...snap.unreadIds], []);
	snap = reconcileCompletedUnread(
		snap,
		[
			{ id: "s1", running: false },
			{ id: "s2", running: false },
		],
		null,
	);
	assert.deepEqual([...snap.unreadIds], ["s2"]);
	snap = reconcileCompletedUnread(snap, [{ id: "s1", running: false }], null);
	assert.deepEqual([...snap.unreadIds], []);
});
