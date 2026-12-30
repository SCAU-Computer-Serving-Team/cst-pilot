import { Download, FolderOpen } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import type { SessionExport } from "../data/types";
import { ErrorNotice } from "../shell/error-notice";

function formatFileSize(bytes: number): string {
	if (bytes < 1024) return `${bytes} B`;
	if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
	return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** 结果展示数量、保存目录与浏览器直下入口；打开目录失败单独重试，不重新生成产物。 */
export function ExportResult({
	result,
	openButtonRef,
}: {
	result: SessionExport;
	openButtonRef?: (el: HTMLButtonElement | null) => void;
}) {
	const [opening, setOpening] = useState(false);
	const [error, setError] = useState("");
	const request = useRef<AbortController | null>(null);
	const trigger = useRef<HTMLButtonElement>(null);
	useEffect(() => () => request.current?.abort(), []);
	async function openDirectory() {
		if (request.current) return;
		const controller = new AbortController();
		request.current = controller;
		setOpening(true);
		setError("");
		try {
			await apiJson<{ launched: boolean }>(`/api/exports/${result.id}/open`, {
				method: "POST",
				signal: controller.signal,
			});
		} catch (cause) {
			if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : "保存目录未能打开，请重试");
		} finally {
			if (request.current === controller) request.current = null;
			if (!controller.signal.aborted) {
				setOpening(false);
				requestAnimationFrame(() => {
					if (!controller.signal.aborted && document.activeElement === document.body) trigger.current?.focus();
				});
			}
		}
	}
	return (
		<section className="export-result" aria-label="导出结果">
			<h2>已保存 {result.files.length} 个文件</h2>
			<div className="export-result-actions">
				<button
					ref={(node) => {
						trigger.current = node;
						openButtonRef?.(node);
					}}
					type="button"
					className="tier-1-btn-outline export-open-directory cjk"
					aria-label={`在文件管理器中打开保存目录：${result.directory}`}
					title={result.directory}
					aria-busy={opening || undefined}
					disabled={opening}
					onClick={() => void openDirectory()}
				>
					<FolderOpen size={16} aria-hidden="true" />
					打开保存目录
				</button>
				{result.files.length === 1 && result.files[0] && (
					<a
						href={result.files[0].url}
						download={result.files[0].name}
						className="tier-1-btn-outline export-download-link"
					>
						<Download size={16} aria-hidden="true" />
						下载文件（{formatFileSize(result.files[0].bytes)}）
					</a>
				)}
			</div>
			{result.files.length > 1 && (
				<ul className="export-download-list" aria-label="下载已导出文件">
					{result.files.map((file) => (
						<li key={file.url}>
							<a href={file.url} download={file.name} className="export-download-item">
								<Download size={14} aria-hidden="true" />
								<span className="export-download-name">{file.name}</span>
								<span className="export-download-size">{formatFileSize(file.bytes)}</span>
							</a>
						</li>
					))}
				</ul>
			)}
			<p className="export-result-path" title={result.directory}>
				{result.directory}
			</p>
			{error && <ErrorNotice message={error} onRetry={() => void openDirectory()} />}
		</section>
	);
}
