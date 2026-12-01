import { WifiOff } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { useGlobalEvents } from "../data/web-state";
import { Notification } from "./notification";

const PEN_DEV_ENABLED = import.meta.env.DEV && import.meta.env.VITE_CST_PEN_DEV === "1";
const PEN_ROLE_KEY = "cst-pen-dev-role";
const PEN_HANDOFF_TS_KEY = "cst-pen-dev-handoff-ts";

/** 开发态 Pen 画布桥接同步：感知桌面端再次 Shift+网页 签发的新票据并自动接管。 */
function usePenDevHandoffSync() {
	useEffect(() => {
		if (!PEN_DEV_ENABLED) return;
		const params = new URLSearchParams(window.location.search);
		const urlRole = params.get("penRole");
		if (urlRole === "primary" || urlRole === "secondary") {
			window.sessionStorage.setItem(PEN_ROLE_KEY, urlRole);
		}
		const role = window.sessionStorage.getItem(PEN_ROLE_KEY) ?? "primary";
		let stopped = false;

		const poll = async () => {
			if (stopped) return;
			try {
				const res = await fetch("/__pen_dev_status", { cache: "no-store" });
				if (!res.ok) return;
				const status = (await res.json()) as {
					ready?: boolean;
					mode?: string | null;
					hasPendingTicket?: boolean;
					ticketRedeemed?: boolean;
					updatedAt?: number;
				};
				if (!status.ready || status.mode !== "desktop-handoff" || !status.updatedAt) return;
				const seen = Number(window.sessionStorage.getItem(PEN_HANDOFF_TS_KEY) ?? "0");
				if (status.updatedAt <= seen) return;
				if (role === "primary" && status.hasPendingTicket) {
					window.sessionStorage.setItem(PEN_HANDOFF_TS_KEY, String(status.updatedAt));
					window.location.assign("/__pen_dev_enter?role=primary");
				} else if (role === "secondary" && status.ticketRedeemed) {
					window.sessionStorage.setItem(PEN_HANDOFF_TS_KEY, String(status.updatedAt));
					window.location.reload();
				}
			} catch {
				// 忽略桥接探测失败。
			}
		};

		const timer = window.setInterval(() => void poll(), 1200);
		return () => {
			stopped = true;
			clearInterval(timer);
		};
	}, []);
}

/** 不重发写入；健康检查补充SSE尚未报告故障的情况。 */
export function ConnectionStatus({ enabled }: { enabled: boolean }) {
	usePenDevHandoffSync();
	const [disconnected, setDisconnected] = useState(false);
	const request = useRef<AbortController | undefined>(undefined),
		active = useRef(true);
	const check = useCallback(async () => {
		request.current?.abort();
		const controller = new AbortController();
		request.current = controller;
		const timeout = window.setTimeout(() => controller.abort(), 2000);
		try {
			await apiJson("/api/health", { signal: controller.signal });
			if (active.current && request.current === controller) setDisconnected(false);
		} catch {
			if (active.current && request.current === controller) setDisconnected(true);
		} finally {
			clearTimeout(timeout);
		}
	}, []);
	useGlobalEvents((name) => {
		if (name === "error") setDisconnected(true);
		if (name === "open") void check();
	}, enabled);
	useEffect(() => {
		if (!enabled) return;
		active.current = true;
		const offline = () => setDisconnected(true),
			online = () => void check();
		window.addEventListener("offline", offline);
		window.addEventListener("online", online);
		const timer = window.setInterval(() => void check(), 3000);
		void check();
		return () => {
			active.current = false;
			request.current?.abort();
			clearInterval(timer);
			window.removeEventListener("offline", offline);
			window.removeEventListener("online", online);
		};
	}, [enabled, check]);
	if (!enabled || !disconnected) return null;
	return (
		<Notification className="connection-status" label="连接状态" kind="warning">
			<WifiOff size={16} aria-hidden="true" />
			<span className="notification-message">连接断开，正在重连，输入已保留。</span>
			<button type="button" className="btn-ghost notice-action" onClick={() => void check()}>
				重新连接
			</button>
			{PEN_DEV_ENABLED ? (
				<a className="btn-ghost notice-action" href="cst-pilot-dev://start-web">
					启动 Web 调试
				</a>
			) : null}
		</Notification>
	);
}
