use super::*;

const MIC: &str = ".composer-voice-btn";
const RECORDING: &str = ".composer-actions[data-voice-state='recording']";
const FLUSHING: &str = ".composer-actions[data-voice-state='flushing']";
const POLISHING: &str = ".composer-actions[data-voice-state='polishing']";
const IDLE: &str = ".composer-actions[data-voice-state='idle']";

// Only device input, package availability and ASR are simulated. Settings, events,
// channel switching, the editor selection and input dispatch use the real app.
const VOICE_FIXTURE: &str = r#"
const voice = window.voiceTest = { opened: 0, stopped: 0, requests: 0 };
Object.defineProperty(navigator, 'mediaDevices', { value: {
    enumerateDevices: async () => [],
    getUserMedia: async () => {
        voice.opened++;
        const track = Object.assign(new EventTarget(), {stop() { voice.stopped++; }});
        return {getTracks: () => [track], getAudioTracks: () => [track]};
    }
}});
window.AudioContext = class {
    sampleRate = 16000;
    gain = {};
    connect() {}
    disconnect() {}
    createMediaStreamSource() { return this; }
    createGain() { return this; }
    createScriptProcessor() {
        queueMicrotask(() => {
            this.onaudioprocess?.({inputBuffer: {getChannelData: () => new Float32Array(voice.samples ?? 4800)}});
            voice.ready = voice.opened;
        });
        return this;
    }
    async close() {}
};
const realFetch = window.fetch.bind(window);
window.fetch = async (path, options) => {
    if (path === '/api/voice/stream/start') {
        if (!voice.streaming) return Response.json({streaming:false, streamId:''});
        voice.lastStart = voice.opened;
        const started = Response.json({streaming:true, streamId:'live-' + voice.opened});
        if (voice.delayStart) return new Promise(resolve => voice.start = () => resolve(started));
        return started;
    }
    if (typeof path === 'string' && path.startsWith('/api/voice/stream/')) {
        if (path.endsWith('/cancel')) {
            voice.cancelled = path;
            return Response.json({ok:true});
        }
        if (path.endsWith('/chunk')) {
            voice.chunkBytes = options.body.byteLength;
            if (voice.failChunk) return Response.json({}, {status:503});
            const result = Response.json({text:'语音😀', isFinal:false});
            if (voice.delayChunk) return new Promise(resolve => voice.chunk = () =>
                resolve(voice.failChunk ? Response.json({}, {status:503}) : result));
            return result;
        }
        voice.tailBytes = options.body.byteLength;
        voice.signal = options.signal;
        return new Promise(resolve => voice.final = () => resolve(Response.json({text:'语音😁', speechDetected:true})));
    }
    if (path === '/api/voice/transcribe') {
        voice.requests++;
        voice.signal = options.signal;
        return new Promise(resolve => {
            voice.finish = () => resolve(Response.json({text: '识别内容', speechDetected: true}));
            voice.fail = () => resolve(Response.json({error: {message: '请前往「设置 · 语音输入」下载并安装离线语音包。'}}, {status: 400}));
        });
    }
    if (path === '/api/voice/polish') {
        const body = JSON.parse(options?.body || '{}');
        voice.polishRequests = (voice.polishRequests || 0) + 1;
        voice.polishSignal = options?.signal;
        if (voice.delayPolish) {
            return new Promise(resolve => {
                voice.resolvePolish = (text) => resolve(Response.json({
                    polished: !!text,
                    text: text || body.rawText,
                    polishMs: 42,
                    speculativeHit: false,
                    fallbackReason: text ? null : 'no_provider'
                }));
            });
        }
        return Response.json({
            polished: false,
            text: body.rawText || '',
            polishMs: 1,
            speculativeHit: false,
            fallbackReason: 'no_provider'
        });
    }
    if (path === '/api/voice/polish/test') {
        voice.probeSignal = options.signal;
        return new Promise(resolve => voice.probeDone = () => resolve(Response.json({ok:true, latencyMs:3})));
    }
    if (path === '/api/voice/polish/event') {
        return Response.json({ok: true});
    }
    if (path !== '/api/settings/voice') return realFetch(path, options);
    if (options?.method === 'PATCH' && voice.delay) await new Promise(resolve => voice.save = resolve);
    const response = await realFetch(path, options);
    if (!response.ok) return response;
    const data = await response.json();
    data.package = {installed: true, state: 'ready', message: ''};
    if (voice.corrupt) data.configError = '配置读取失败';
    voice.settings = data.settings;
    return Response.json(data);
};
voice.patch = enabled => realFetch('/api/settings/voice', {
    method: 'PATCH', body: JSON.stringify({enabled}),
    headers: {'Content-Type':'application/json', 'X-CST-Web-Request':'1','Idempotency-Key':crypto.randomUUID()}
}).then(response => response.ok);
"#;

async fn run_js(page: &WebPage, expression: &str) {
    assert!(
        page.eval_json::<bool>(expression).await.unwrap(),
        "{expression}"
    );
}

#[tokio::test]
async fn web_voice_streaming_revisions_cancel_and_late_responses() {
    WebBrowser::run("web_voice_streaming", Default::default(), async |browser, server| {
        let app = app_client(server);
        let (_context, page) = new_page(browser).await;
        page.add_init_script(VOICE_FIXTURE).await.unwrap();
        page.goto(&app.open_web().await.unwrap().url).await.unwrap();
        page.wait_for_selector(COMPOSER).await.unwrap();
        page.wait_for("toggle", "voiceTest.settings?.triggerMode === 'toggle'").await.unwrap();
        page.fill(COMPOSER, "甲😀乙").await.unwrap();
        run_js(&page, r#"(() => {
            voiceTest.streaming = true;
            voiceTest.editor = document.querySelector('.composer-input');
            voiceTest.draft = () => sessionStorage.getItem('cst-draft:new');
            getSelection().collapse(voiceTest.editor.firstChild, 3);
            return voiceTest.draft() === '甲😀乙';
        })()"#).await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("partial", "voiceTest.editor.textContent === '甲😀语音😀乙'").await.unwrap();
        run_js(&page, "voiceTest.chunkBytes === 9600 && voiceTest.draft() === '甲😀乙' && document.querySelector('.composer-left-tools').inert && !document.querySelector('.composer-voice-rail').inert").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("finish", "voiceTest.tailBytes === 0 && !!voiceTest.final").await.unwrap();
        run_js(&page, "(getSelection().setBaseAndExtent(voiceTest.editor.firstChild, 0, voiceTest.editor.firstChild, 3), true)").await;
        run_js(&page, "(!document.querySelector('.composer-left-tools').inert && document.querySelector('.composer-voice-rail').inert && (voiceTest.final(), true))").await;
        page.wait_for("commit", "voiceTest.draft() === '甲😀语音😁乙'").await.unwrap();
        page.wait_for_selector(IDLE).await.unwrap();

        run_js(&page, "(voiceTest.delayStart = true)").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("pending start", "!!voiceTest.start").await.unwrap();
        page.press_key("Escape").await.unwrap();
        run_js(&page, "(voiceTest.start(), voiceTest.delayStart = false, true)").await;
        page.wait_for("cancel late start", "voiceTest.cancelled === '/api/voice/stream/live-2/cancel'").await.unwrap();

        run_js(&page, "(voiceTest.final = null, voiceTest.delayChunk = true)").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("pending chunk", "!!voiceTest.chunk").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        run_js(&page, "(voiceTest.chunk(), true)").await;
        page.wait_for("finish after chunk", "!!voiceTest.final").await.unwrap();
        // FlushingLocal is non-interruptible by clicking the mic spinner or pressing Esc.
        page.click(MIC).await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        run_js(&page, "!voiceTest.signal.aborted").await;
        run_js(&page, "(voiceTest.final(), voiceTest.failChunk = true)").await;
        page.wait_for_selector(IDLE).await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for("failed chunk released", "voiceTest.cancelled === '/api/voice/stream/live-4/cancel'").await.unwrap();
        page.wait_for_selector(IDLE).await.unwrap();
        run_js(&page, "voiceTest.requests === 0 && voiceTest.stopped === 4").await;

        // A short recording may already own a worker stream even without the first chunk.
        run_js(&page, "(voiceTest.failChunk = false, voiceTest.delayChunk = false, voiceTest.samples = 800, true)").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("short stream started", "voiceTest.lastStart === 5").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for("short stream released", "voiceTest.cancelled === '/api/voice/stream/live-5/cancel'").await.unwrap();
        page.wait_for_selector(IDLE).await.unwrap();
        run_js(&page, "voiceTest.requests === 0 && voiceTest.stopped === 5").await;
        run_js(&page, "(voiceTest.samples = 4800, voiceTest.chunk = null, voiceTest.delayChunk = true)").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for("last chunk pending", "!!voiceTest.chunk").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        run_js(&page, "(voiceTest.failChunk = true, voiceTest.chunk(), true)").await;
        page.wait_for("failed last chunk released", "voiceTest.cancelled === '/api/voice/stream/live-6/cancel'").await.unwrap();
        page.wait_for_selector(IDLE).await.unwrap();
        assert_no_js_errors(&page);
    }).await;
}

#[tokio::test]
async fn web_voice_motion_focus_ime_and_discard() {
    WebBrowser::run("web_voice_motion", Default::default(), async |browser, server| {
        let (_context, page) = new_page(browser).await;
        page.add_init_script(VOICE_FIXTURE).await.unwrap();
        page.set_viewport(390, 780).await.unwrap();
        page.set_reduced_motion(false).await.unwrap();
        page.goto(&app_client(server).open_web().await.unwrap().url).await.unwrap();
        page.wait_for_selector(COMPOSER).await.unwrap();
        page.wait_for("voice ready", "!!voiceTest.settings").await.unwrap();
        run_js(&page, r#"(() => {
            const root = document.createElement('div');
            root.className = 'app-layout';
            root.dataset.routeEntry = 'true';
            root.dataset.viewTransitions = 'false';
            root.style.position = 'absolute';
            root.innerHTML = '<div class="workspace-content"><main class="chat-main" data-first-turn-enter="true"><header class="chat-header"></header><div class="chat-composer-area"></div></main></div>';
            document.body.append(root);
            const names = () => ['.chat-header', '.chat-composer-area'].map(s => getComputedStyle(root.querySelector(s)).animationName);
            const [header, composer] = names();
            root.querySelector('main').removeAttribute('data-first-turn-enter');
            const normal = names();
            root.remove();
            return header === 'first-turn-header-in' && composer === 'none' && normal.every(n => n !== 'none');
        })()"#).await;
        page.focus(COMPOSER).await.unwrap();
        run_js(&page, r#"(() => {
            const editor = voiceTest.editor = document.querySelector('.composer-input');
            const composer = voiceTest.composer = editor.closest('.composer');
            voiceTest.streaming = true;
            voiceTest.draft = () => sessionStorage.getItem('cst-draft:new');
            voiceTest.at = selector => document.activeElement.matches(selector);
            voiceTest.pos = () => ['.composer-model-controls', '.composer-send'].map(s => document.querySelector(s).getBoundingClientRect().right);
            voiceTest.right = voiceTest.pos();
            voiceTest.caretHidden = () => getComputedStyle(editor).caretColor === 'rgba(0, 0, 0, 0)';
            document.execCommand('insertText', false, '甲😀');
            if (composer.querySelector('.composer-ta-mirror, .composer-smooth-caret, .composer-in-tok')) return false;
            if (voiceTest.caretHidden()) return false;
            editor.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
            editor.textContent = '甲😁';
            getSelection().collapse(editor.firstChild, 3);
            editor.dispatchEvent(new InputEvent('input', {bubbles:true, isComposing:true}));
            if (voiceTest.draft() !== '甲😀') return false;
            editor.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true}));
            return voiceTest.draft() === '甲😁' && !voiceTest.caretHidden();
        })()"#).await;
        page.focus(MIC).await.unwrap();
        page.press_key("Enter").await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.wait_for("focus moves to cancel", "voiceTest.at('.composer-voice-close')").await.unwrap();
        run_js(&page, "voiceTest.composer.dataset.voiceActive === 'true' && voiceTest.caretHidden()").await;
        // Narrow viewport (< 520px) switches to compact 10-bar recording and hides model controls.
        run_js(&page, r#"(() => {
            const actions = document.querySelector('.composer-actions');
            const model = document.querySelector('.composer-model-controls');
            const bars = document.querySelectorAll('.composer-voice-bar');
            const rail = document.querySelector('.composer-voice-rail').getBoundingClientRect();
            return actions.dataset.voiceCompact === 'true'
                && getComputedStyle(model).display === 'none'
                && bars.length === 10
                && rail.right <= innerWidth;
        })()"#).await;
        page.press_key("ArrowRight").await.unwrap();
        run_js(&page, "voiceTest.at('.composer-voice-close')").await;
        // Expanding to desktop width restores model controls with roving focus and pinned right alignment.
        page.set_viewport(840, 780).await.unwrap();
        page.wait_for("desktop width restores model controls", "document.querySelector('.composer-actions').dataset.voiceCompact !== 'true' && getComputedStyle(document.querySelector('.composer-model-controls')).display !== 'none'").await.unwrap();
        run_js(&page, "(voiceTest.right = voiceTest.pos(), true)").await;
        page.press_key("ArrowRight").await.unwrap();
        run_js(&page, "!!document.activeElement.closest('.composer-model-controls')").await;
        page.press_key("ArrowLeft").await.unwrap();
        run_js(&page, "voiceTest.at('.composer-voice-close')").await;
        page.wait_for("live text", "!!voiceTest.editor.querySelector('[data-voice-preview]')").await.unwrap();
        run_js(&page, r#"(() => {
            const cancel = document.querySelector('.composer-voice-close').getBoundingClientRect();
            const model = document.querySelector('.composer-model-controls').getBoundingClientRect();
            return cancel.right <= model.left && voiceTest.pos().every((x,i) => Math.abs(x - voiceTest.right[i]) <= 1) && voiceTest.caretHidden();
        })()"#).await;
        run_js(&page, "(voiceTest.delayPolish = true)").await;
        page.press_key("Escape").await.unwrap();
        // Esc cutoff preserves already-recognized text and enters Polishing (caret restored, Send unlocked).
        page.wait_for_selector(POLISHING).await.unwrap();
        run_js(&page, "!voiceTest.composer.dataset.voiceActive && !voiceTest.caretHidden() && voiceTest.draft() === '甲😁语音😀'").await;
        run_js(&page, "(voiceTest.resolvePolish('整理结果'), voiceTest.delayPolish = false, true)").await;
        page.wait_for_selector(IDLE).await.unwrap();
        page.wait_for("polished text applied", "voiceTest.draft() === '甲😁整理结果' && !voiceTest.editor.querySelector('[data-voice-preview]')").await.unwrap();
        page.focus(COMPOSER).await.unwrap();
        page.insert_text("新").await.unwrap();
        page.wait_for("native insert after polish", "voiceTest.draft() === '甲😁整理结果新'").await.unwrap();
        page.set_reduced_motion(true).await.unwrap();
        page.insert_text("字").await.unwrap();
        run_js(&page, "voiceTest.draft() === '甲😁整理结果新字' && !voiceTest.caretHidden()").await;
        assert_no_js_errors(&page);
    }).await;
}

#[tokio::test]
async fn web_voice_recording_selection_and_standby() {
    WebBrowser::run("web_voice", Default::default(), async |browser, server| {
        let app = app_client(server);
        let (_context, page) = new_page(browser).await;
        page.add_init_script(VOICE_FIXTURE).await.unwrap();
        page.goto(&app.open_web().await.unwrap().url).await.unwrap();
        page.wait_for_selector(COMPOSER).await.unwrap();
        page.fill(COMPOSER, "草稿").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.wait_for("first capture ready", "voiceTest.ready === 1 && voiceTest.opened > voiceTest.stopped").await.unwrap();
        page.focus(COMPOSER).await.unwrap();
        page.press_key("Enter").await.unwrap();
        run_js(&page, "!!document.querySelector(\".composer-actions[data-voice-state='recording']\") && voiceTest.stopped === 0").await;
        page.press_key("AltRight").await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        page.wait_for("transcription", "voiceTest.requests === 1").await.unwrap();
        run_js(&page, "(voiceTest.fail(), true)").await;
        // Transcription failure silently exits back to idle with zero failure UI or toast.
        page.wait_for_selector(IDLE).await.unwrap();
        run_js(&page, "!document.querySelector('.composer-voice-retry') && !document.querySelector('.error-notification')").await;
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.wait_for("second capture ready", "voiceTest.ready === 2 && voiceTest.opened > voiceTest.stopped").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        page.wait_for("second transcription", "voiceTest.requests === 2").await.unwrap();
        run_js(&page, r#"(() => {
            const root = document.querySelector('.composer-input');
            const outside = document.body.appendChild(document.createTextNode('outside'));
            getSelection().setBaseAndExtent(root.firstChild, 0, outside, 4);
            voiceTest.finish();
            return !root.contains(getSelection().focusNode);
        })()"#).await;
        page.wait_for("append inside draft", "sessionStorage.getItem('cst-draft:new') === '草稿识别内容'").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.wait_for("third capture ready", "voiceTest.ready === 3 && voiceTest.opened > voiceTest.stopped").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for_selector(FLUSHING).await.unwrap();
        page.wait_for("pending transcription", "voiceTest.requests === 3").await.unwrap();
        run_js(&page, "voiceTest.patch(false)").await;
        page.wait_for("disabled cancels upload", "voiceTest.signal.aborted").await.unwrap();
        run_js(&page, "(voiceTest.finish(), voiceTest.corrupt = true, voiceTest.patch(true))").await;
        page.wait_for("settings refreshed", "voiceTest.settings.enabled === true").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for("config error detail", "!!document.querySelector('.error-notification')?.textContent.includes('配置读取失败')").await.unwrap();
        run_js(&page, "voiceTest.opened === 3 && sessionStorage.getItem('cst-draft:new') === '草稿识别内容'").await;
        run_js(&page, "(sessionStorage.setItem('cst-draft:new:saved', JSON.stringify([{text:'切换后的草稿',images:[]}])), true)").await;
        page.reload().await.unwrap();
        page.wait_for_selector(".composer-saved-draft").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.wait_for("reload capture ready", "voiceTest.ready === 1 && voiceTest.opened > voiceTest.stopped").await.unwrap();
        page.press_key("AltRight").await.unwrap();
        page.wait_for("in flight before replacement", "voiceTest.requests === 1").await.unwrap();
        page.click(".composer-saved-draft").await.unwrap();
        page.wait_for("replaced draft cancels upload", "voiceTest.signal.aborted && sessionStorage.getItem('cst-draft:new') === '切换后的草稿'").await.unwrap();
        run_js(&page, "(voiceTest.finish(), true)").await;
        assert_eq!(server.mock_llm().request_count(), 0);
        assert_no_js_errors(&page);

        navigate(&page, server, "/settings/voice").await;
        page.wait_for("monitor active", "voiceTest.opened > voiceTest.stopped").await.unwrap();
        page.set_viewport(320, 780).await.unwrap();
        page.wait_for("test button fits narrow screen", r#"(() => {
            const row = document.querySelector('.settings-voice-polish-control');
            const button = row?.querySelector('.settings-voice-test-btn');
            return button && button.getBoundingClientRect().right <= row.getBoundingClientRect().right + 1
                && button.getBoundingClientRect().right <= innerWidth;
        })()"#).await.unwrap();
        page.set_viewport(1280, 820).await.unwrap();
        page.click(".settings-voice-test-btn").await.unwrap();
        page.wait_for("probe active", "!!voiceTest.probeSignal").await.unwrap();
        page.click("button[aria-label='AI 智能整理']").await.unwrap();
        page.wait_for("probe cancelled", "voiceTest.probeSignal.aborted && !voiceTest.settings.aiPolish").await.unwrap();
        run_js(&page, "(voiceTest.probeDone(), true)").await;
        run_js(&page, "Object.defineProperty(document, 'hidden', {configurable:true, value:true}); document.dispatchEvent(new Event('visibilitychange'))").await;
        page.wait_for("hidden monitor stopped", "voiceTest.opened === voiceTest.stopped").await.unwrap();
        run_js(&page, "delete document.hidden; document.dispatchEvent(new Event('visibilitychange'))").await;
        page.wait_for("monitor resumed", "voiceTest.opened > voiceTest.stopped").await.unwrap();
        run_js(&page, "(voiceTest.delay = true)").await;
        page.click("button[aria-label='启用语音输入']").await.unwrap();
        page.wait_for("pending PATCH", "!!voiceTest.save && document.querySelector('.settings-voice-mic-trigger').disabled && document.querySelector('.settings-hotkey-trigger').disabled").await.unwrap();
        run_js(&page, "(voiceTest.save(), true)").await;
        page.wait_for("PATCH done", "!document.querySelector('.settings-voice-mic-trigger').disabled").await.unwrap();
        app.close_web().await.unwrap();
        page.wait_for_selector(STANDBY).await.unwrap();
        page.wait_for("standby monitor stopped", "voiceTest.opened === voiceTest.stopped").await.unwrap();
        assert_no_js_errors(&page);
    }).await;
}
