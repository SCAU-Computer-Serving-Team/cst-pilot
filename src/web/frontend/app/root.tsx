import { useEffect } from "react";
import { Links, Meta, Outlet, Scripts, ScrollRestoration, useLocation } from "react-router";
import { collectDraftImages } from "./composer/draft-images";
import { attachWebLogReporter } from "./data/web-log.ts";
import { useWebSettings } from "./data/web-settings-store";
import { installFocusInputShortcut } from "./shell/input-shortcuts";
import { installSafeViewTransition } from "./shell/safe-view-transition";
import { THEME_BOOT_SCRIPT } from "./shell/theme";
import stylesheet from "./styles.css?url";

export function meta() {
	return [{ title: "CST Pilot" }];
}

export function links() {
	return [
		{ rel: "icon", type: "image/svg+xml", href: "/favicon.svg" },
		{ rel: "stylesheet", href: stylesheet },
	];
}

export function Layout({ children }: { children: React.ReactNode }) {
	return (
		<html lang="zh-CN" suppressHydrationWarning>
			<head>
				<meta charSet="utf-8" />
				<meta name="viewport" content="width=device-width, initial-scale=1" />
				<script
					// biome-ignore lint/security/noDangerouslySetInnerHtml: 首屏防闪白内联主题同步脚本，纯常量无外部输入。
					dangerouslySetInnerHTML={{ __html: THEME_BOOT_SCRIPT }}
				/>
				<Meta />
				<Links />
			</head>
			<body>
				{children}
				<ScrollRestoration />
				<Scripts />
			</body>
		</html>
	);
}

export function HydrateFallback() {
	return <main>正在载入 CST Pilot…</main>;
}

export default function App() {
	const { pathname } = useLocation();
	useWebSettings(pathname !== "/_export");
	useEffect(() => {
		void collectDraftImages().catch(() => {
			/* 引用无法核实时暂停回收。 */
		});
		const syncVisibility = () => {
			if (document.hidden) document.documentElement.dataset.pageHidden = "true";
			else delete document.documentElement.dataset.pageHidden;
		};
		syncVisibility();
		document.addEventListener("visibilitychange", syncVisibility);
		const detachFocus = installFocusInputShortcut();
		const detachSafeViewTransition = installSafeViewTransition(document);
		const detachWebLogs = attachWebLogReporter(window);
		return () => {
			document.removeEventListener("visibilitychange", syncVisibility);
			delete document.documentElement.dataset.pageHidden;
			detachFocus();
			detachSafeViewTransition();
			detachWebLogs();
		};
	}, []);
	return <Outlet />;
}
