/*
 * 设置页：一级入口列表（分类）→ 点击进入二级明细页（对齐原版 SettingsScreen 的两级结构）。
 *
 * 分区（对齐原版 SettingsSection）：
 *   下载     —— 引擎 / 线程数 / 保存目录
 *   网络     —— GitHub 镜像 / GitHub Token
 *   外观     —— 主题色 / 深浅色
 *   数据与日志 —— 数据目录说明
 *   通用     —— 下载引擎状态（aria2 / gopeed）与一键准备
 *   关于与更新 —— 跳转关于页
 *
 * 依赖 app.js 全局能力：Yunx.invoke / router / ui.toast / state.settings / setSetting
 */
'use strict';

const SETTINGS = (() => {
  const { invoke, router, ui, state, listen } = window.Yunx;

  const THEME_COLORS = [
    { hex: '#6750A4', name: '紫' },
    { hex: '#006A6A', name: '青' },
    { hex: '#7D5260', name: '玫瑰' },
    { hex: '#4A5C92', name: '蓝灰' },
  ];

  /** 一级分区定义（对齐原版 SettingsSection） */
  const SECTIONS = [
    { id: 'download', title: '下载', summary: '引擎部署 · 线程数 · 保存目录' },
    { id: 'network', title: '网络', summary: 'GitHub 镜像 · Token' },
    { id: 'appearance', title: '外观', summary: '主题色 · 深浅色 · 语言' },
    { id: 'datalog', title: '数据与日志', summary: '数据目录 · 任务数据' },
    { id: 'about', title: '关于与更新', summary: '版本 · 更新检查 · 开源许可' },
  ];

  const view = {
    host: null,
    section: null, // null = 一级页
    animate: null, // 'in' | 'out' | null（只在切换时播一次）
    engine: { aria2: null, gopeed: null },
    engineStatusBox: null,
    engineProgressText: '',
    busy: {},
  };

  /* ---------------- 小工具 ---------------- */
  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = text;
    return n;
  }
  function button(label, cls, onClick) {
    const b = el('button', cls, label);
    b.type = 'button';
    if (onClick) b.addEventListener('click', (e) => {
      e.preventDefault();
      onClick(e);
    });
    return b;
  }
  function errText(err) {
    const raw = err && err.message ? err.message : String(err || '');
    const text = raw.replace(/^Error:\s*/, '').trim() || '未知错误';
    return window.__YunxI18n ? window.__YunxI18n.localizeMessage(text) : text;
  }
  function toast(msg, type = 'info', ms) {
    if (ui && ui.toast) ui.toast(msg, type, ms || 2600);
  }
  function settings() {
    return state.settings || {};
  }
  function createSaveStatus() {
    const s = el('span', 'hint save-status', '');
    s.style.flex = 'none';
    s.style.minWidth = '3.5em';
    s.style.color = 'var(--success)';
    s.style.opacity = '0';
    s.style.transition = 'opacity .3s ease';
    return s;
  }
  /** 绑定文本设置：仅在 blur/change 且值相对上次已保存值真的变化时才保存；成功后行尾短暂提示「已保存」。返回 save() 供外部触发。 */
  function bindTextSetting(input, key, transform, statusEl) {
    const norm = (v) => {
      const s = v == null ? '' : String(v);
      return transform ? transform(s) : s;
    };
    let lastSaved = norm(settings()[key] ?? '');
    let seq = 0;
    let appliedSeq = 0;
    let pending = null;
    let fadeTimer = 0;
    let clearTimer = 0;
    const showSaved = () => {
      if (!statusEl) return;
      clearTimeout(fadeTimer);
      clearTimeout(clearTimer);
      statusEl.textContent = '已保存';
      statusEl.style.opacity = '1';
      fadeTimer = window.setTimeout(() => {
        statusEl.style.opacity = '0';
      }, 1500);
      clearTimer = window.setTimeout(() => {
        statusEl.textContent = '';
      }, 1850);
    };
    const save = async () => {
      const next = norm(input.value);
      if (next === lastSaved) return true;
      if (pending && pending.value === next) return pending.promise;
      const mySeq = ++seq;
      const promise = (async () => {
        const ok = await setSetting(key, next);
        if (ok && mySeq >= appliedSeq) {
          appliedSeq = mySeq;
          lastSaved = next;
          showSaved();
        }
        return ok;
      })();
      pending = { value: next, promise };
      try {
        return await promise;
      } finally {
        if (pending && pending.promise === promise) pending = null;
      }
    };
    input.addEventListener('blur', () => { save(); });
    input.addEventListener('change', () => { save(); });
    return save;
  }

  function sectionLabel(text) {
    return el('div', 'section-title', text);
  }
  function fieldRow(title, subtitle) {
    const wrap = el('div', 'field');
    wrap.append(el('div', 'field-label', title));
    if (subtitle) wrap.append(el('div', 'hint', subtitle));
    return wrap;
  }
  function segmented(options, initial, onChange) {
    const box = el('div', 'segmented');
    let current = initial;
    const syncActive = () => [...box.children].forEach((c, i) => c.classList.toggle('seg-active', options[i].value === current));
    options.forEach((opt) => {
      const b = button(opt.label, 'seg' + (opt.value === current ? ' seg-active' : ''), async () => {
        if (opt.value === current) return;
        const prev = current;
        current = opt.value;
        syncActive();
        if (!onChange) return;
        try {
          const ok = await onChange(opt.value);
          if (ok === false) {
            current = prev;
            syncActive();
          }
        } catch (_) {
          current = prev;
          syncActive();
        }
      });
      box.append(b);
    });
    return box;
  }
  function colorPicker(options, initial, onChange) {
    const box = el('div', 'chips');
    let current = initial;
    const syncActive = () => [...box.children].forEach((c, i) => {
      c.classList.toggle('swatch-active', options[i].hex.toLowerCase() === String(current).toLowerCase());
    });
    options.forEach((opt) => {
      const swatch = button('', 'swatch' + (opt.hex.toLowerCase() === String(initial).toLowerCase() ? ' swatch-active' : ''), async () => {
        if (opt.hex.toLowerCase() === String(current).toLowerCase()) return;
        const prev = current;
        current = opt.hex;
        syncActive();
        if (!onChange) return;
        try {
          const ok = await onChange(opt.hex);
          if (ok === false) {
            current = prev;
            syncActive();
          }
        } catch (_) {
          current = prev;
          syncActive();
        }
      });
      swatch.style.background = opt.hex;
      swatch.title = opt.name;
      box.append(swatch);
    });
    return box;
  }

  async function setSetting(key, value) {
    try {
      const updated = await window.Yunx.setSetting(key, value);
      if (updated && typeof updated === 'object') {
        state.settings = { ...(state.settings || {}), ...updated };
      } else if (state.settings && typeof state.settings === 'object') {
        state.settings[key] = value;
      }
      return true;
    } catch (err) {
      toast('保存设置失败：' + errText(err), 'error');
      return false;
    }
  }

  /* ---------------- 引擎 ---------------- */
  let engineLoadSeq = 0;
  async function loadEngines() {
    const seq = ++engineLoadSeq;
    try {
      const st = await invoke('engine_status');
      if (seq !== engineLoadSeq) return;
      view.engine = st || {};
    } catch (_) {
      if (seq !== engineLoadSeq) return;
      view.engine = {};
    }
    patchEngineArea();
  }

  function isEngineBusy(engine) {
    return Object.keys(view.busy).some((k) => k.startsWith(engine + ':') && view.busy[k]);
  }

  /** 只重绘引擎状态卡片内的状态行与操作按钮（不触碰引擎分段、线程滑块、文本输入框） */
  function patchEngineArea() {
    const box = (view.engineStatusBox && view.engineStatusBox.isConnected)
      ? view.engineStatusBox
      : document.getElementById('engine-status-box');
    if (!box || !box.isConnected) return;
    if (view.host && view.host.isConnected && !view.host.contains(box)) return;
    const current = String(settings().engine || 'builtin');
    const nodes = [];
    if (current !== 'builtin') {
      const st = (view.engine && view.engine[current]) || {};
      const engineBusy = isEngineBusy(current);
      const stateText = !st.installed ? '未安装' : st.running ? '运行中' : '已安装';
      const row = el('div', 'row-between');
      const info = el('div', 'row');
      info.append(el('span', st.installed ? 'badge badge-ok' : 'badge', stateText));
      if (st.installed) info.append(el('span', 'list-row-sub', 'v' + (st.version || '?')));
      if (st.path) {
        const pathEl = el('span', 'list-row-sub engine-path-inline', st.path);
        pathEl.title = st.path;
        info.append(pathEl);
      }
      row.append(info);
      const btns = el('div', 'row');
      const prepareBusy = !!view.busy[current + ':prepare'];
      if (!st.installed) {
        const b = button(prepareBusy ? '准备中…' : '一键准备', 'btn btn-sm', () => engineAction(current, 'prepare'));
        b.disabled = engineBusy;
        btns.append(b);
      } else {
        const startBusy = !!view.busy[current + ':start'];
        const stopBusy = !!view.busy[current + ':stop'];
        const toggleLabel = stopBusy ? '停止中…' : startBusy ? '启动中…' : st.running ? '停止' : '启动';
        const toggleBtn = button(toggleLabel, 'btn btn-sm btn-outline', () => engineAction(current, st.running ? 'stop' : 'start'));
        toggleBtn.disabled = engineBusy;
        const updateBtn = button(prepareBusy ? '检查中…' : '检查更新', 'btn btn-sm btn-ghost', () => engineAction(current, 'prepare'));
        updateBtn.disabled = engineBusy;
        btns.append(toggleBtn, updateBtn);
      }
      row.append(btns);
      nodes.push(row);
    }
    if (view.engineProgressText) {
      const line = el('div', 'hint', view.engineProgressText);
      line.id = 'engine-progress-line';
      nodes.push(line);
    }
    box.replaceChildren(...nodes);
    box.hidden = nodes.length === 0;
  }

  /** 引擎包下载进度行（「一键准备」时显示：已下载 / 总大小 / 百分比），放在引擎操作按钮行之后 */
  function showEngineProgress(engine, downloaded, total) {
    const mb = (n) => (Number(n || 0) / 1048576).toFixed(1) + ' MB';
    const d = Number(downloaded || 0);
    const t = Number(total || 0);
    view.engineProgressText = engine + ' 下载中… ' + mb(d) + (t > 0 ? ' / ' + mb(t) + ' (' + ((d * 100) / t).toFixed(1) + '%)' : '');
    const box = (view.engineStatusBox && view.engineStatusBox.isConnected)
      ? view.engineStatusBox
      : document.getElementById('engine-status-box');
    const line = box && box.isConnected ? box.querySelector('#engine-progress-line') : null;
    if (line && box.lastElementChild === line) {
      line.textContent = view.engineProgressText;
      box.hidden = false;
    } else {
      patchEngineArea();
    }
  }
  function clearEngineProgress() {
    view.engineProgressText = '';
    const line = document.getElementById('engine-progress-line');
    if (line) line.remove();
  }

  async function engineAction(engine, action) {
    const key = engine + ':' + action;
    if (isEngineBusy(engine)) return;
    view.busy[key] = true;
    patchEngineArea();
    let stopEngineProgress = null;
    try {
      if (action === 'prepare') {
        try {
          stopEngineProgress = await listen('engine-progress', (ev) => {
            const p = (ev && ev.payload) || {};
            if (String(p.engine || '') !== engine) return;
            showEngineProgress(engine, p.downloaded, p.total);
          });
        } catch (_) {}
        toast('正在准备 ' + engine + '（下载/校验/解压）…', 'info', 4000);
        await invoke('engine_prepare', { engine });
        toast(engine + ' 已就绪', 'success');
      } else if (action === 'start') {
        await invoke('engine_start', { engine });
        toast(engine + ' 已启动', 'success');
      } else if (action === 'stop') {
        await invoke('engine_stop', { engine });
        toast(engine + ' 已停止', 'info');
      }
    } catch (err) {
      toast(engine + ' 操作失败：' + errText(err), 'error', 5000);
    } finally {
      try { if (stopEngineProgress) stopEngineProgress(); } catch (_) {}
      clearEngineProgress();
      view.busy[key] = false;
      patchEngineArea();
      await loadEngines();
    }
  }

  /* ---------------- 线程数 ---------------- */
  function renderThreadSection(box) {
    if (!box) return;
    const engineNow = String(settings().engine || 'builtin');
    const threadKey = engineNow === 'aria2' ? 'threads_aria2' : engineNow === 'gopeed' ? 'threads_gopeed' : 'threads_builtin';
    const ENGINE_NAME = { builtin: '内置分片', aria2: 'Aria2', gopeed: 'Gopeed' };
    // 档位：滑块的每一格就是一个线程数档位（2 的幂）；Gopeed 后端实际上限 256，Aria2 上限 16，内置维持原上限
    const LEVELS = engineNow === 'aria2'
      ? [1, 2, 4, 8, 16]
      : engineNow === 'gopeed'
        ? [1, 2, 4, 8, 16, 32, 64, 128, 256]
        : [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384];
    const MAX_THREADS = LEVELS[LEVELS.length - 1];
    const nearestLevel = (n) => {
      let best = LEVELS[0];
      for (const l of LEVELS) if (Math.abs(Math.log2(l) - Math.log2(n)) < Math.abs(Math.log2(best) - Math.log2(n))) best = l;
      return best;
    };
    const clampThreads = (n) => Math.max(1, Math.min(MAX_THREADS, Math.round(n)));
    const savedThreads = () => {
      const raw = Number(settings()[threadKey]);
      const fallback = engineNow === 'builtin' ? 8 : 16;
      return clampThreads(Number.isFinite(raw) && raw > 0 ? raw : fallback);
    };
    let threadVal = savedThreads();
    let savingThreads = false;

    const titleEl = sectionLabel('');
    titleEl.replaceChildren(el('span', null, '线程数'), document.createTextNode(' ('), el('span', null, ENGINE_NAME[engineNow]), document.createTextNode(')'));
    const threadRow = el('div', 'thread-row');
    threadRow.append(el('span', 'hint', '少'));
    const slider = document.createElement('input');
    slider.type = 'range';
    slider.min = '0';
    slider.max = String(LEVELS.length - 1);
    slider.step = '1';
    slider.className = 'thread-slider';
    const numInput = document.createElement('input');
    numInput.type = 'number';
    numInput.min = '1';
    numInput.max = String(MAX_THREADS);
    numInput.className = 'input thread-num';
    threadRow.append(slider, el('span', 'hint', '多'), numInput, el('span', 'hint', '线程'));
    const updateFill = (idx) => slider.style.setProperty('--fill', ((idx / Math.max(1, LEVELS.length - 1)) * 100).toFixed(1) + '%');
    const idxOfValue = (v) => {
      const i = LEVELS.indexOf(nearestLevel(Math.max(1, v)));
      return i >= 0 ? i : 0;
    };
    const preset = el('div', 'chips');
    preset.id = 'thread-presets';
    const presets = engineNow === 'aria2' ? [2, 4, 8, 16] : engineNow === 'gopeed' ? [8, 16, 64, 128, 256] : [8, 16, 64, 256, 1024];
    const highlightPresets = () => {
      [...preset.children].forEach((c) => c.classList.toggle('chip-primary', Number(c.dataset.n) === threadVal));
    };
    const syncFromIndex = (idx) => {
      const i = Math.max(0, Math.min(LEVELS.length - 1, Math.round(idx)));
      threadVal = LEVELS[i];
      numInput.value = String(threadVal);
      slider.value = String(i);
      updateFill(i);
      highlightPresets();
    };
    const syncExact = (n) => {
      threadVal = clampThreads(n);
      numInput.value = String(threadVal);
      const i = idxOfValue(threadVal);
      slider.value = String(i);
      updateFill(i);
      highlightPresets();
    };
    const threadsDirtyRef = { dirty: false };
    const saveThreads = async () => {
      if (savingThreads) {
        // 保存期间又改了值：登记脏标记，本轮结束后补存最新值，避免界面显示与落盘不一致
        threadsDirtyRef.dirty = true;
        return false;
      }
      const nextStr = String(threadVal);
      if (String(settings()[threadKey] ?? '') === nextStr) return true;
      savingThreads = true;
      threadsDirtyRef.dirty = false;
      let ok = false;
      try {
        ok = await setSetting(threadKey, String(threadVal));
        if (!ok && !threadsDirtyRef.dirty) syncExact(savedThreads());
        return ok;
      } finally {
        savingThreads = false;
        // 仅在本次保存成功且期间有新修改时补存最新值；失败且脏时保留用户当前输入，不自动重试死循环
        if (ok && threadsDirtyRef.dirty && box.isConnected) {
          threadsDirtyRef.dirty = false;
          saveThreads();
        }
      }
    };
    presets.forEach((n) => {
      const b = button(String(n), 'chip chip-outline', () => {
        syncFromIndex(idxOfValue(n));
        saveThreads();
      });
      b.dataset.n = String(n);
      preset.append(b);
    });
    slider.addEventListener('input', () => syncFromIndex(Number(slider.value)));
    slider.addEventListener('change', () => { saveThreads(); });
    numInput.addEventListener('change', () => {
      const parsed = parseInt(numInput.value, 10);
      if (!Number.isFinite(parsed) || Number.isNaN(parsed)) {
        numInput.value = String(threadVal);
        return;
      }
      syncExact(parsed);
      saveThreads();
    });
    syncExact(threadVal);
    const hintText = engineNow === 'aria2'
      ? 'Aria2 单服务器最多 16 连接；建议 8~16。'
      : engineNow === 'gopeed'
        ? 'Gopeed 单任务上限 256 线程，过大值收益有限。'
        : '滑块按对数刻度（每拖一格翻倍），也可直接输入精确值；建议 8~64，超大值仅适合极大带宽。';
    box.replaceChildren(titleEl, threadRow, preset, el('div', 'hint', hintText));
  }

  /* ---------------- 渲染 ---------------- */
  function render() {
    const host = view.host;
    if (!host || !host.isConnected) return;
    const active = document.activeElement;
    let savedFocus = null;
    if (active && host.contains(active) && active.dataset && active.dataset.settingKey) {
      savedFocus = {
        key: active.dataset.settingKey,
        value: active.value,
        start: typeof active.selectionStart === 'number' ? active.selectionStart : null,
        end: typeof active.selectionEnd === 'number' ? active.selectionEnd : null,
      };
    }
    host.replaceChildren();

    if (view.section) {
      renderSection(host, view.section);
    } else {
      renderIndex(host);
    }
    if (savedFocus) {
      const nextInput = host.querySelector('[data-setting-key="' + savedFocus.key + '"]');
      if (nextInput) {
        nextInput.value = savedFocus.value;
        nextInput.focus();
        if (savedFocus.start != null && nextInput.setSelectionRange) {
          try { nextInput.setSelectionRange(savedFocus.start, savedFocus.end); } catch (_) {}
        }
      }
    }
  }

  function renderIndex(host) {
    const wrap = el('div');
    if (view.animate === 'out') {
      wrap.classList.add('index-enter');
      view.animate = null;
    }
    host.append(wrap);
    const head = el('div', 'page-head');
    const box = el('div', 'grow');
    box.append(el('h1', 'page-title', '设置'));
    box.append(el('div', 'page-sub', '按分类进入对应设置项'));
    head.append(box);
    wrap.append(head);

    const list = el('div', 'stack');
    SECTIONS.forEach((section) => {
      const card = el('div', 'list-row clickable settings-entry');
      const main = el('div', 'list-row-main');
      main.append(el('div', 'list-row-title', section.title));
      main.append(el('div', 'list-row-sub', section.summary));
      card.append(main);
      const arrow = el('div', 'settings-arrow', '›');
      card.append(arrow);
      card.addEventListener('click', () => {
        if (section.id === 'about') {
          router.go('about');
          return;
        }
        view.section = section.id;
        view.animate = 'in';
        render();
      });
      list.append(card);
    });
    wrap.append(list);
  }

  function sectionHead(host, title, subtitle) {
    const head = el('div', 'browse-head');
    const back = button('', 'icon-btn', () => {
      view.section = null;
      view.animate = 'out';
      render();
    });
    back.innerHTML = '<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"></polyline></svg>';
    back.title = '返回设置';
    const box = el('div', 'grow');
    box.append(el('div', 'browse-title', title));
    if (subtitle) box.append(el('div', 'browse-sub', subtitle));
    head.append(back, box);
    host.append(head);
  }

  function renderSection(host, sectionId) {
    const section = SECTIONS.find((s) => s.id === sectionId);
    const wrap = el('div', 'section-wrap');
    if (view.animate === 'in') {
      wrap.classList.add('section-enter');
      view.animate = null;
    }
    host.append(wrap);
    sectionHead(wrap, section ? section.title : '设置', section ? section.summary : '');

    const card = el('div', 'card stack');
    wrap.append(card);

    if (sectionId === 'download') {
      // —— 引擎：一行三选一，选中项下方一行状态 + 操作 ——
      card.append(sectionLabel('下载引擎'));
      const ENGINE_DESC = {
        builtin: '内置分片引擎：Range 多线程 + 写后校验，服务器不支持 Range 时自动回退单流，无需部署。',
        aria2: 'Aria2：独立多线程引擎（JSON-RPC 控制），多连接 + 断点续传，适合大文件。',
        gopeed: 'Gopeed：现代下载库（REST API 控制），支持多协议，可作备用引擎。',
      };
      const descHint = el('div', 'hint', ENGINE_DESC[String(settings().engine || 'builtin')] || ENGINE_DESC.builtin);
      const engineStatusBox = el('div', 'stack');
      engineStatusBox.id = 'engine-status-box';
      engineStatusBox.hidden = true;
      view.engineStatusBox = engineStatusBox;
      card.append(
        segmented(
          [
            { label: '内置', value: 'builtin' },
            { label: 'Aria2', value: 'aria2' },
            { label: 'Gopeed', value: 'gopeed' },
          ],
          String(settings().engine || 'builtin'),
          async (v) => {
            if (!(await setSetting('engine', v))) return false;
            const now = String(settings().engine || 'builtin');
            descHint.textContent = ENGINE_DESC[now] || ENGINE_DESC.builtin;
            renderThreadSection(threadBox);
            patchEngineArea();
            return true;
          }
        )
      );
      card.append(descHint);
      card.append(engineStatusBox);
      patchEngineArea();

      card.append(el('div', 'divider'));
      // —— 线程数：三个引擎各自独立（滑动条范围随引擎），切换引擎只局部重绘本区域 ——
      const threadBox = el('div', 'stack');
      renderThreadSection(threadBox);
      card.append(threadBox);

      card.append(el('div', 'divider'));
      // —— 保存目录 ——
      card.append(sectionLabel('保存目录'));
      const dirRow = el('div', 'row');
      const dirInput = el('input', 'input');
      dirInput.dataset.settingKey = 'save_dir';
      dirInput.style.flex = '1 1 auto';
      dirInput.style.minWidth = '0';
      dirInput.style.width = 'auto';
      dirInput.placeholder = '留空使用系统下载目录';
      dirInput.value = String(settings().save_dir ?? '');
      const dirStatus = createSaveStatus();
      const saveDirNow = bindTextSetting(dirInput, 'save_dir', (v) => v.trim(), dirStatus);
      const pickBtn = button('选择…', 'btn btn-sm btn-outline', async () => {
        try {
          let picked = null;
          if (window.__TAURI__ && window.__TAURI__.dialog && window.__TAURI__.dialog.open) {
            picked = await window.__TAURI__.dialog.open({ directory: true, multiple: false });
          } else {
            picked = await invoke('pick_directory');
          }
          if (picked) {
            dirInput.value = String(picked);
            const ok = await saveDirNow();
            dirInput.value = String(settings().save_dir ?? '');
            if (ok) toast('保存目录已更新', 'success');
          }
        } catch (err) {
          toast('选择目录失败：' + errText(err), 'error');
        }
      });
      dirRow.append(dirInput, pickBtn, dirStatus);
      card.append(dirRow);
      card.append(el('div', 'hint', '留空则保存到系统下载目录（Downloads）。'));

      card.append(el('div', 'divider'));
      // —— 夸克免转存 ——
      card.append(sectionLabel('夸克免转存下载'));
      const noSaveRow = el('div', 'row-between');
      const noSaveLeft = el('div', 'grow');
      noSaveLeft.append(el('div', 'list-row-title', '免转存获取下载链接'));
      noSaveLeft.append(el('div', 'list-row-sub', '直接换直链，不写入你的网盘（推荐）'));
      noSaveRow.append(noSaveLeft);
      const noSaveToggle = button('', 'switch', () => {});
      noSaveToggle.setAttribute('role', 'switch');
      const syncNoSave = (on) => {
        noSaveToggle.classList.toggle('on', on);
        noSaveToggle.setAttribute('aria-checked', on ? 'true' : 'false');
      };
      let noSaveOn = String(settings().quark_no_save_download || 'false') === 'true';
      let noSaveSaving = false;
      syncNoSave(noSaveOn);
      noSaveToggle.addEventListener('click', async () => {
        if (noSaveSaving) return;
        const next = !noSaveOn;
        noSaveSaving = true;
        noSaveToggle.disabled = true;
        try {
          const ok = await setSetting('quark_no_save_download', next ? 'true' : 'false');
          if (ok) {
            noSaveOn = next;
            syncNoSave(noSaveOn);
          }
        } finally {
          noSaveSaving = false;
          noSaveToggle.disabled = false;
        }
      });
      noSaveRow.append(noSaveToggle);
      card.append(noSaveRow);
    } else if (sectionId === 'network') {
      card.append(sectionLabel('GitHub 镜像前缀'));
      const mirrorRow = el('div', 'row');
      const mirror = el('input', 'input');
      mirror.dataset.settingKey = 'mirror_prefix';
      mirror.style.flex = '1 1 auto';
      mirror.style.minWidth = '0';
      mirror.style.width = 'auto';
      mirror.placeholder = '留空使用内置镜像（https://cdn.gh-proxy.org/）';
      mirror.value = String(settings().mirror_prefix ?? '');
      const mirrorStatus = createSaveStatus();
      bindTextSetting(mirror, 'mirror_prefix', (v) => v.trim(), mirrorStatus);
      mirrorRow.append(mirror, mirrorStatus);
      card.append(mirrorRow);
      card.append(el('div', 'hint', '用于更新检查/引擎下载直连失败时的兜底加速。'));
      card.append(el('div', 'divider'));
      card.append(sectionLabel('GitHub Token'));
      const tokenRow = el('div', 'row');
      const token = el('input', 'input');
      token.type = 'password';
      token.dataset.settingKey = 'github_token';
      token.style.flex = '1 1 auto';
      token.style.minWidth = '0';
      token.style.width = 'auto';
      token.placeholder = '可选：填写后提高 GitHub API 限额（60 → 5000 次/小时）';
      token.value = String(settings().github_token ?? '');
      const tokenStatus = createSaveStatus();
      bindTextSetting(token, 'github_token', (v) => v.trim(), tokenStatus);
      tokenRow.append(token, tokenStatus);
      card.append(tokenRow);
    } else if (sectionId === 'appearance') {
      card.append(sectionLabel('主题色'));
      card.append(
        colorPicker(THEME_COLORS, settings().theme_color || '#6750A4', (hex) => setSetting('theme_color', hex))
      );
      card.append(el('div', 'divider'));
      card.append(sectionLabel('深浅模式'));
      card.append(
        segmented(
          [
            { label: '跟随系统', value: 'auto' },
            { label: '深色', value: 'dark' },
            { label: '浅色', value: 'light' },
          ],
          String(settings().theme || 'dark'),
          (v) => setSetting('theme', v)
        )
      );
      card.append(el('div', 'divider'));
      card.append(sectionLabel('语言'));
      card.append(
        segmented(
          [
            { label: '跟随系统', value: 'auto' },
            { label: '简体中文', value: 'zh' },
            { label: 'English', value: 'en' },
          ],
          String(settings().language || 'auto'),
          async (v) => {
            const ok = await setSetting('language', v);
            if (!ok) return false;
            try {
              sessionStorage.setItem('yunx.resumePage', 'settings');
              if (view.section) sessionStorage.setItem('yunx.settingsSection', String(view.section));
            } catch (_) {}
            // 切换语言后重新加载界面（DOM 翻译按新语言重新应用）
            window.location.reload();
            return true;
          }
        )
      );
      card.append(el('div', 'hint', '界面语言跟随系统自动切换；也可在此手动指定。'));
    } else if (sectionId === 'datalog') {
      card.append(sectionLabel('数据目录'));
      card.append(el('div', 'hint', '任务与账号数据保存在：'));
      card.append(el('div', 'list-row-sub', '账号、设置与任务数据保存在本机用户目录（升级版本不会丢失）'));
      card.append(button('打开数据目录', 'btn btn-sm btn-outline', () => {
        invoke('open_data_dir').catch((err) => toast('打开失败：' + errText(err), 'error'));
      }));
      card.append(el('div', 'divider'));
      card.append(sectionLabel('任务数据'));
      card.append(el('div', 'hint', '下载任务在「下载」页管理：可暂停、继续、重试、删除（删除不影响已保存的文件）。'));
    }
  }

  /* ---------------- 页面入口 ---------------- */
  function renderSettings(host) {
    view.host = host;
    try {
      const savedSection = sessionStorage.getItem('yunx.settingsSection');
      if (savedSection) {
        sessionStorage.removeItem('yunx.settingsSection');
        if (SECTIONS.some((s) => s.id === savedSection && s.id !== 'about')) {
          view.section = savedSection;
          view.animate = null;
        }
      }
    } catch (_) {}
    render();
    loadEngines();
  }

  router.register('settings', renderSettings);
  return { renderSettings };
})();
