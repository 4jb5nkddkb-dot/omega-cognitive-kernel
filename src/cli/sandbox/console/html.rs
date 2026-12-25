//! Embedded HTML UI renderer for the pure-Rust Tailscale mobile console.

use super::{
    format_bytes, html_escape, kill_switch_status, list_artifacts, load_approval_tickets,
    read_fleet_worker_count, ConsoleConfig,
};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalTicket};

pub(super) fn render_console_html(
    cfg: &ConsoleConfig,
    host: &str,
    port: u16,
    bind_source: &str,
) -> String {
    let ks = kill_switch_status(&cfg.kill_switch_path);
    let ks_active = ks["active"].as_bool().unwrap_or(false);
    let tickets = load_approval_tickets(&cfg.state_dir);
    let pending: Vec<&ApprovalTicket> = tickets
        .iter()
        .filter(|t| t.status == ApprovalStatus::Pending)
        .collect();
    let fleet_workers = read_fleet_worker_count(&cfg.fleet_manifest);
    let items = list_artifacts(&cfg.artifact_dir);

    let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();
    let cad_count = items.iter().filter(|i| i.category == "cad").count();
    let pcb_count = items.iter().filter(|i| i.category == "pcb").count();
    let vid_count = items.iter().filter(|i| i.category == "video").count();

    let hitl_html = if pending.is_empty() {
        r#"<div class="hitl-empty">当前无待审批的高危操作票据（系统处于安全放行状态）。</div>"#
            .to_string()
    } else {
        pending
            .iter()
            .map(|t| {
                let tid = t.ticket_id.to_string();
                let short_id = &tid[..8];
                let tool = html_escape(&format!("{}/{}", t.server, t.tool));
                let reason = html_escape(&t.reason);
                format!(
                    r#"<div class="hitl-card" id="ticket-{tid}">
  <div class="hitl-head"><span class="badge warn">待审批 HITL</span><span class="meta">{short_id}…</span></div>
  <div class="fname">{tool}</div>
  <div class="hitl-reason">{reason}</div>
  <div class="card-actions">
    <button class="btn approve" data-ticket="{tid}" data-action="approve" onclick="decideTicketEl(this)">批准执行</button>
    <button class="btn deny" data-ticket="{tid}" data-action="deny" onclick="decideTicketEl(this)">拒绝拦截</button>
  </div>
</div>"#
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let cards_html = if items.is_empty() {
        r#"<div class="empty-state">成品目录暂时为空。跑一次 3D 建模或 PCB 导出预设后点右上角刷新即可查看。</div>"#
            .to_string()
    } else {
        items
            .iter()
            .map(|item| {
                let name_esc = html_escape(&item.name);
                let url_esc = html_escape(&item.url);
                let meta = html_escape(&format!("{} · {}", item.size_human, item.mtime_iso));
                let (badge, media) = match item.ext.as_str() {
                    ".png" | ".jpg" | ".jpeg" | ".gif" => (
                        r#"<span class="badge cad">3D 渲染图</span>"#,
                        format!(
                            r#"<div class="media-box dark-mat" data-url="{url_esc}" data-name="{name_esc}" data-light="false" onclick="openLightboxEl(this)"><img src="{url_esc}" alt="{name_esc}" loading="lazy"></div>"#,
                        ),
                    ),
                    ".svg" => (
                        r#"<span class="badge pcb">PCB 矢量图</span>"#,
                        format!(
                            r#"<div class="media-box light-mat" data-url="{url_esc}" data-name="{name_esc}" data-light="true" onclick="openLightboxEl(this)"><img src="{url_esc}" alt="{name_esc}" loading="lazy"></div>"#,
                        ),
                    ),
                    ".mp4" | ".webm" => (
                        r#"<span class="badge video">沙箱录像</span>"#,
                        format!(
                            r#"<div class="media-box dark-mat"><video controls playsinline preload="metadata" src="{url_esc}"></video></div>"#,
                        ),
                    ),
                    ".json" => {
                        let pills = item
                            .json_summary
                            .as_ref()
                            .map(|pairs| {
                                pairs
                                    .iter()
                                    .map(|(k, v)| {
                                        format!(
                                            r#"<span class="kv"><b>{}</b>: {}</span>"#,
                                            html_escape(k),
                                            html_escape(v)
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default();
                        let preview = html_escape(item.json_preview.as_deref().unwrap_or("{}"));
                        (
                            r#"<span class="badge pcb">DRC / 报告</span>"#,
                            format!(
                                r#"<div class="code-box"><div class="kv-row">{pills}</div><pre>{preview}</pre></div>"#
                            ),
                        )
                    }
                    ".stl" => (
                        r#"<span class="badge cad">3D 模型</span>"#,
                        r#"<div class="empty-box">3D STL 模型文件（点击下方下载到本地切片或 3D 查看器打开）</div>"#
                            .to_string(),
                    ),
                    _ => {
                        let preview =
                            html_escape(item.text_preview.as_deref().unwrap_or("(源码文件)"));
                        (
                            r#"<span class="badge other">工程源码</span>"#,
                            format!(r#"<div class="code-box"><pre>{preview}</pre></div>"#),
                        )
                    }
                };
                format!(
                    r#"<article class="card" data-cat="{}">
  <div class="card-head">{badge}<span class="meta">{meta}</span></div>
  <div class="fname">{name_esc}</div>
  {media}
  <div class="card-actions">
    <a class="btn" href="{}" target="_blank" rel="noopener">新窗口打开</a>
    <a class="btn primary" href="{}">下载原文件</a>
  </div>
</article>"#,
                    item.category, item.url, item.download_url
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let access_url = html_escape(&format!("http://{host}:{port}/"));
    let root_label = html_escape(&cfg.artifact_dir.display().to_string());
    let ks_path_label = html_escape(&cfg.kill_switch_path.display().to_string());
    let (ks_cls, ks_title, ks_btn, ks_act) = if ks_active {
        (
            "ks-banner tripped",
            "紧急熔断已激活（所有沙箱高危调用已冻结）",
            "解除熔断恢复运行",
            "clear",
        )
    } else {
        (
            "ks-banner armed",
            "紧急熔断待命（沙箱控制面正常运行）",
            "一键紧急熔断 (ABORT)",
            "trip",
        )
    };

    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>Omega v5 原生移动控制台</title>
<style>
  :root {{ --bg:#0b1020; --card:#141b33; --border:#253055; --text:#eef2ff; --muted:#9aa7cc; --accent:#5b8cff; --cad:#38bdf8; --pcb:#34d399; --video:#f472b6; --danger:#ef4444; --ok:#10b981; --warn:#f59e0b; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif; background:var(--bg); color:var(--text); padding:calc(14px + env(safe-area-inset-top)) 14px calc(96px + env(safe-area-inset-bottom)); }}
  header,.panel-box {{ max-width:960px; margin:0 auto 14px; background:var(--card); border:1px solid var(--border); border-radius:16px; padding:16px; }}
  .top-row {{ display:flex; justify-content:space-between; align-items:center; gap:10px; flex-wrap:wrap; }}
  h1 {{ margin:0; font-size:1.2rem; }} h2 {{ margin:0 0 10px; font-size:1rem; }}
  .sub {{ color:var(--muted); font-size:0.84rem; margin-top:6px; word-break:break-all; }}
  .stats {{ display:flex; gap:10px; flex-wrap:wrap; margin-top:10px; font-size:0.82rem; color:var(--muted); }}
  .stats span {{ background:#0f162b; border:1px solid var(--border); padding:4px 10px; border-radius:999px; }}
  .ks-banner {{ max-width:960px; margin:0 auto 14px; border-radius:16px; padding:14px 16px; display:flex; justify-content:space-between; align-items:center; gap:12px; flex-wrap:wrap; }}
  .ks-banner.armed {{ background:rgba(16,185,129,0.12); border:1px solid rgba(16,185,129,0.45); }}
  .ks-banner.tripped {{ background:rgba(239,68,68,0.18); border:1px solid rgba(239,68,68,0.65); }}
  .ks-btn {{ border:none; border-radius:10px; padding:9px 16px; font-size:0.88rem; font-weight:700; cursor:pointer; color:#fff; }}
  .ks-banner.armed .ks-btn {{ background:var(--danger); }} .ks-banner.tripped .ks-btn {{ background:var(--ok); }}
  .hitl-grid {{ display:grid; grid-template-columns:repeat(auto-fill,minmax(280px,1fr)); gap:12px; }}
  .hitl-card {{ background:#0f162b; border:1px solid rgba(245,158,11,0.45); border-radius:14px; padding:12px; display:flex; flex-direction:column; gap:8px; }}
  .hitl-head {{ display:flex; justify-content:space-between; align-items:center; }}
  .hitl-reason,.hitl-empty {{ font-size:0.84rem; color:var(--muted); }}
  .filters {{ max-width:960px; margin:0 auto 14px; display:flex; gap:8px; flex-wrap:wrap; }}
  .pill {{ background:var(--card); color:var(--text); border:1px solid var(--border); padding:7px 14px; border-radius:999px; font-size:0.86rem; cursor:pointer; }}
  .pill.active {{ background:var(--accent); border-color:var(--accent); color:#fff; font-weight:600; }}
  .grid {{ max-width:960px; margin:0 auto; display:grid; grid-template-columns:repeat(auto-fill,minmax(300px,1fr)); gap:14px; }}
  .card {{ background:var(--card); border:1px solid var(--border); border-radius:16px; padding:14px; display:flex; flex-direction:column; gap:10px; }}
  .card.hidden {{ display:none; }}
  .card-head {{ display:flex; justify-content:space-between; align-items:center; gap:8px; flex-wrap:wrap; }}
  .badge {{ font-size:0.74rem; padding:3px 9px; border-radius:999px; font-weight:600; }}
  .badge.cad {{ background:rgba(56,189,248,0.16); color:var(--cad); }} .badge.pcb {{ background:rgba(52,211,153,0.16); color:var(--pcb); }}
  .badge.video {{ background:rgba(244,114,182,0.16); color:var(--video); }} .badge.warn {{ background:rgba(245,158,11,0.18); color:var(--warn); }}
  .badge.other {{ background:rgba(154,167,204,0.16); color:var(--muted); }}
  .meta {{ color:var(--muted); font-size:0.76rem; }} .fname {{ font-size:0.92rem; font-weight:600; word-break:break-all; }}
  .media-box {{ border-radius:12px; overflow:hidden; border:1px solid var(--border); display:flex; align-items:center; justify-content:center; min-height:180px; cursor:zoom-in; }}
  .dark-mat {{ background:#090d1a; }} .light-mat {{ background:#f8fafc; padding:12px; }}
  .media-box img,.media-box video {{ width:100%; max-height:280px; object-fit:contain; display:block; }}
  .code-box {{ background:#0a0f1f; border:1px solid var(--border); border-radius:12px; padding:10px; overflow-x:auto; }}
  .code-box pre {{ margin:6px 0 0; font-size:0.76rem; color:#dbeafe; white-space:pre-wrap; word-break:break-word; }}
  .kv-row {{ display:flex; gap:6px; flex-wrap:wrap; }} .kv {{ background:#16213e; border:1px solid var(--border); border-radius:8px; padding:3px 8px; font-size:0.75rem; }}
  .empty-box,.empty-state {{ background:#0f162b; border:1px dashed var(--border); border-radius:12px; padding:24px 14px; color:var(--muted); font-size:0.84rem; text-align:center; grid-column:1/-1; }}
  .card-actions {{ display:flex; gap:8px; margin-top:auto; }}
  .btn {{ flex:1; text-align:center; text-decoration:none; font-size:0.84rem; padding:8px 10px; border-radius:10px; border:1px solid var(--border); color:var(--text); background:#0f162b; cursor:pointer; }}
  .btn.primary {{ background:var(--accent); border-color:var(--accent); color:#fff; font-weight:600; }}
  .btn.approve {{ background:var(--ok); border-color:var(--ok); color:#fff; font-weight:700; }}
  .btn.deny {{ background:var(--danger); border-color:var(--danger); color:#fff; font-weight:700; }}
  .refresh-btn {{ background:var(--accent); color:#fff; border:none; border-radius:10px; padding:8px 14px; font-size:0.86rem; font-weight:600; cursor:pointer; }}
  #lightbox {{ position:fixed; inset:0; background:rgba(5,8,18,0.92); display:none; flex-direction:column; align-items:center; justify-content:center; padding:16px; z-index:999; }}
  #lightbox.open {{ display:flex; }} #lightbox-img {{ max-width:96vw; max-height:82vh; object-fit:contain; border-radius:10px; }}
  #lightbox-img.light {{ background:#f8fafc; padding:12px; }} #lightbox-cap {{ color:var(--text); margin-top:10px; font-size:0.88rem; text-align:center; }}
</style>
</head>
<body>
<header>
  <div class="top-row">
    <h1>Omega v5 原生移动控制台与成品预览</h1>
    <div style="display:flex;gap:8px;flex-wrap:wrap;">
      <button class="pill" id="auto-refresh-btn" onclick="toggleAutoRefresh()">自动刷新: 关</button>
      <button class="refresh-btn" onclick="location.reload()">刷新状态</button>
    </div>
  </div>
  <div class="sub">访问地址：{access_url}（{bind_source} · Rust 单二进制内嵌） · 成品目录：{root_label}</div>
  <div class="stats">
    <span>沙箱车队 {fleet_workers}</span>
    <span>待审批 {}</span>
    <span>成品 {} ({})</span>
    <span>3D {cad_count}</span>
    <span>PCB {pcb_count}</span>
    <span>录像 {vid_count}</span>
  </div>
</header>
<section class="{ks_cls}" id="kill-switch-banner">
  <div><strong>{ks_title}</strong><div class="sub" style="margin-top:4px;">熔断文件：{ks_path_label}</div></div>
  <button class="ks-btn" onclick="toggleKillSwitch('{ks_act}')">{ks_btn}</button>
</section>
<section class="panel-box" id="hitl-panel">
  <h2>待审批 HITL 票据（{}）</h2>
  <div class="hitl-grid">{hitl_html}</div>
</section>
<div class="filters">
  <button class="pill active" onclick="filterCards('all', this)">全部 ({})</button>
  <button class="pill" onclick="filterCards('cad', this)">3D 渲染与模型 ({cad_count})</button>
  <button class="pill" onclick="filterCards('pcb', this)">PCB 与校验 ({pcb_count})</button>
  <button class="pill" onclick="filterCards('video', this)">沙箱录像 ({vid_count})</button>
</div>
<main class="grid">{cards_html}</main>
<div id="lightbox" onclick="closeLightbox()"><img id="lightbox-img" src="" alt=""><div id="lightbox-cap"></div></div>
<script>
async function toggleKillSwitch(action) {{
  const msg = action === 'trip' ? '确认立即触发紧急熔断并冻结所有沙箱调用？' : '确认解除紧急熔断并恢复运行？';
  if (!confirm(msg)) return;
  const resp = await fetch('/api/kill-switch/' + action, {{
    method: 'POST',
    headers: {{ 'X-Omega-Console': '1' }},
  }});
  if (resp.ok) location.reload();
}}
async function decideTicket(ticketId, action) {{
  const resp = await fetch('/api/approvals/' + encodeURIComponent(ticketId) + '/' + action, {{
    method: 'POST',
    headers: {{ 'X-Omega-Console': '1' }},
  }});
  if (resp.ok) location.reload();
  else alert('审批操作失败: ' + resp.status);
}}
function decideTicketEl(el) {{
  decideTicket(el.dataset.ticket || '', el.dataset.action || '');
}}
function filterCards(cat, btn) {{
  document.querySelectorAll('.pill').forEach(p => p.classList.remove('active'));
  btn.classList.add('active');
  document.querySelectorAll('.card').forEach(c => c.classList.toggle('hidden', cat !== 'all' && c.dataset.cat !== cat));
}}
function openLightbox(url, name, lightBg) {{
  const lb = document.getElementById('lightbox');
  const img = document.getElementById('lightbox-img');
  img.src = url; img.className = lightBg ? 'light' : '';
  document.getElementById('lightbox-cap').textContent = name + '（轻点空白处关闭）';
  lb.classList.add('open');
}}
function openLightboxEl(el) {{
  openLightbox(el.dataset.url || '', el.dataset.name || '', el.dataset.light === 'true');
}}
function closeLightbox() {{ document.getElementById('lightbox').classList.remove('open'); }}
let autoRefreshTimer = null;
function applyAutoRefresh() {{
  const enabled = localStorage.getItem('omega_console_auto_refresh') === '1';
  const btn = document.getElementById('auto-refresh-btn');
  if (btn) {{
    btn.textContent = enabled ? '自动刷新: 开 (5s)' : '自动刷新: 关';
    btn.classList.toggle('active', enabled);
  }}
  if (autoRefreshTimer) {{ clearInterval(autoRefreshTimer); autoRefreshTimer = null; }}
  if (enabled) {{
    autoRefreshTimer = setInterval(() => {{
      const lb = document.getElementById('lightbox');
      if (!lb || !lb.classList.contains('open')) location.reload();
    }}, 5000);
  }}
}}
function toggleAutoRefresh() {{
  const cur = localStorage.getItem('omega_console_auto_refresh') === '1';
  localStorage.setItem('omega_console_auto_refresh', cur ? '0' : '1');
  applyAutoRefresh();
}}
applyAutoRefresh();
</script>
</body>
</html>"#,
        pending.len(),
        items.len(),
        html_escape(&format_bytes(total_bytes)),
        pending.len(),
        items.len(),
    )
}
