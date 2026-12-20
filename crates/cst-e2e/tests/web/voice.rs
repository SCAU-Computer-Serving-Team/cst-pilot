use super::*;

const MIC: &str = ".composer-voice-btn";
const RECORDING: &str = ".composer-voice-time";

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
        queueMicrotask(() => this.onaudioprocess?.({inputBuffer: {getChannelData: () => new Float32Array(4800)}}));
        return this;
    }
    async close() {}
};
const realFetch = window.fetch.bind(window);
window.fetch = async (path, options) => {
    if (path === '/api/voice/transcribe') {
        voice.requests++;
        voice.signal = options.signal;
        return new Promise(resolve => {
            voice.finish = () => resolve(Response.json({text: '识别内容', speechDetected: true}));
            voice.fail = () => resolve(Response.json({error: {message: '请前往「设置 · 语音输入」下载并安装离线语音包。'}}, {status: 400}));
        });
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
async fn web_voice_recording_retry_selection_and_standby() {
    WebBrowser::run("web_voice", Default::default(), async |browser, server| {
        let app = app_client(server);
        let (_context, page) = new_page(browser).await;
        page.add_init_script(VOICE_FIXTURE).await.unwrap();
        page.goto(&app.open_web().await.unwrap().url).await.unwrap();
        page.wait_for_selector(COMPOSER).await.unwrap();
        page.fill(COMPOSER, "草稿").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.focus(COMPOSER).await.unwrap();
        page.press_key("Enter").await.unwrap();
        run_js(&page, "!!document.querySelector('.composer-voice-time') && voiceTest.stopped === 0").await;
        page.click(MIC).await.unwrap();
        page.wait_for("transcription", "voiceTest.requests === 1").await.unwrap();
        run_js(&page, "(voiceTest.fail(), true)").await;
        page.wait_for_selector(".composer-voice-retry").await.unwrap();
        run_js(&page, "document.querySelector('.composer-voice-err').textContent.endsWith('安装离线语音包。')").await;
        page.click(".composer-voice-retry").await.unwrap();
        page.wait_for("retry", "voiceTest.requests === 2").await.unwrap();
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
        page.click(MIC).await.unwrap();
        page.wait_for("pending transcription", "voiceTest.requests === 3").await.unwrap();
        run_js(&page, "voiceTest.patch(false)").await;
        page.wait_for("disabled cancels upload", "voiceTest.signal.aborted").await.unwrap();
        run_js(&page, "(voiceTest.finish(), voiceTest.corrupt = true, voiceTest.patch(true))").await;
        page.wait_for("settings refreshed", "voiceTest.settings.enabled === true").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for("config error detail", "!!document.querySelector('.error-notification')?.textContent.includes('配置读取失败')").await.unwrap();
        run_js(&page, "voiceTest.opened === 2 && sessionStorage.getItem('cst-draft:new') === '草稿识别内容'").await;
        run_js(&page, "(sessionStorage.setItem('cst-draft:new:saved', JSON.stringify([{text:'切换后的草稿',images:[]}])), true)").await;
        page.reload().await.unwrap();
        page.wait_for_selector(".composer-saved-draft").await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for_selector(RECORDING).await.unwrap();
        page.click(MIC).await.unwrap();
        page.wait_for("in flight before replacement", "voiceTest.requests === 1").await.unwrap();
        page.click(".composer-saved-draft").await.unwrap();
        page.wait_for("replaced draft cancels upload", "voiceTest.signal.aborted && sessionStorage.getItem('cst-draft:new') === '切换后的草稿'").await.unwrap();
        run_js(&page, "(voiceTest.finish(), true)").await;
        assert_eq!(server.mock_llm().request_count(), 0);
        assert_no_js_errors(&page);

        navigate(&page, server, "/settings/voice").await;
        page.wait_for("monitor active", "voiceTest.opened > voiceTest.stopped").await.unwrap();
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
