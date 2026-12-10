use cst_desktop::workbench::markdown_view::MarkdownStreamStore;

#[gpui_kit::test]
async fn streaming_markdown_incremental_push_str_and_unclosed_code_fence(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);

    cx.update(|cx| {
        let mut store = MarkdownStreamStore::default();
        let mut acc = String::new();

        let first_entity = store.sync_entry("msg-stream-1", "# 磁盘与驱动巡检报告\n\n", cx);
        let first_id = first_entity.entity_id();
        acc.push_str("# 磁盘与驱动巡检报告\n\n");

        // Stream 120 incremental chunks including a long single paragraph and an unclosed ```powershell code block
        for i in 0..80 {
            let chunk = format!("第{i}段连续采样说明，核对系统卷簇大小与驱动签名状态。");
            acc.push_str(&chunk);
            let current = store.sync_entry("msg-stream-1", &acc, cx);
            assert_eq!(
                current.entity_id(),
                first_id,
                "streaming delta {i} must mutate existing TextViewState via push_str without recreating Entity"
            );
        }

        acc.push_str("\n\n```powershell\nGet-Volume | Format-Table DriveLetter, SizeRemaining\n");
        for i in 0..40 {
            let line = format!("Write-Output '采样行 {i}'\n");
            acc.push_str(&line);
            let current = store.sync_entry("msg-stream-1", &acc, cx);
            assert_eq!(current.entity_id(), first_id);
        }

        // Finalize closing fence via `message_end` snapshot reconciliation (`set_text` / `push_str`)
        acc.push_str("```\n\n| 盘符 | 剩余空间 |\n|---|---|\n| C: | 128 GB |\n");
        let finalized = store.sync_entry("msg-stream-1", &acc, cx);
        assert_eq!(finalized.entity_id(), first_id);
        assert_eq!(store.len(), 1);
    });
}
