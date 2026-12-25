/* ==========================================================================
   跨机构会诊受理系统 · 受理台交互（任务 57/58）
   --------------------------------------------------------------------------
   - 接数据：左列待受理列表由数据驱动渲染（粘性表头 + 行悬停 + 数值右对齐
     tabular-nums）；超过 200 行分页（按页取，不一次性渲染）。
   - 写回闸门联动：缺项逐条确认 / 忽略（忽略必填理由）；全部阻断项处理后才
     解锁写回；降级态（模型未参与）显示紫条并保持禁用。
   - 反馈提示：写回成功显示回执号、失败显示可读原因与重试入口；3 秒自动收起。
   - 取数与判定由 Rust 核心库承担；本层只渲染与联动（命令层口径见 src-tauri）。
   ========================================================================== */

(function () {
  "use strict";

  var body = document.body;

  /* ================================================================ 数据 */

  // 待受理样例数据（与 fixtures / 金标准同构的脱敏样例；接数据时由核心库供给）
  var QUEUE_DATA = [
    { req: "REQ-20261123-014", org: "城关镇卫生院", time: "2026-11-23 09:14", missing: 3, state: "待受理" },
    { req: "REQ-20261123-013", org: "红旗社区卫生院", time: "2026-11-23 08:52", missing: 0, state: "待受理" },
    { req: "REQ-20261123-012", org: "李圩镇卫生院", time: "2026-11-23 08:31", missing: 1, state: "待补件" },
    { req: "REQ-20261123-011", org: "平滩镇卫生院", time: "2026-11-23 08:07", missing: 5, state: "待受理" },
    { req: "REQ-20261122-026", org: "东风镇卫生院", time: "2026-11-22 17:45", missing: 2, state: "待受理" },
    { req: "REQ-20261122-025", org: "青山乡卫生院", time: "2026-11-22 16:20", missing: 0, state: "待受理" },
    { req: "REQ-20261122-024", org: "双河口卫生院", time: "2026-11-22 15:58", missing: 4, state: "待受理" },
    { req: "REQ-20261122-023", org: "金塘镇卫生院", time: "2026-11-22 14:12", missing: 1, state: "待补件" },
    { req: "REQ-20261122-022", org: "沙洲镇卫生院", time: "2026-11-22 11:36", missing: 0, state: "待受理" },
    { req: "REQ-20261121-018", org: "大通镇卫生院", time: "2026-11-21 10:02", missing: 6, state: "待受理" },
    { req: "REQ-20261121-017", org: "沿河镇卫生院", time: "2026-11-21 09:18", missing: 2, state: "待受理" },
    { req: "REQ-20261121-016", org: "新桥乡卫生院", time: "2026-11-21 08:40", missing: 0, state: "待受理" },
  ];

  // 演示分页：?demo=big 生成 240 行（验证「超过 200 行分页、按页取」路径）
  if (/[?&]demo=big/.test(window.location.search)) {
    var orgs = ["城关镇卫生院", "红旗社区卫生院", "李圩镇卫生院", "平滩镇卫生院", "东风镇卫生院"];
    for (var i = QUEUE_DATA.length; i < 240; i++) {
      QUEUE_DATA.push({
        req: "REQ-DEMO-" + String(i).padStart(4, "0"),
        org: orgs[i % orgs.length],
        time: "2026-11-2" + (i % 9) + " 1" + (i % 9) + ":0" + (i % 6),
        missing: i % 7,
        state: i % 5 === 0 ? "待补件" : "待受理",
      });
    }
  }

  var PAGE_SIZE = 20; // 每页 20 条（按页取，不一次性渲染）
  var currentPage = 1;

  /* ================================================================ 形态切换 */

  var viewButtons = Array.prototype.slice.call(
    document.querySelectorAll("[data-view-target]")
  );

  function applyView(name) {
    if (!name) return;
    body.setAttribute("data-view", name);
    viewButtons.forEach(function (btn) {
      btn.setAttribute(
        "aria-pressed",
        btn.getAttribute("data-view-target") === name ? "true" : "false"
      );
    });
  }

  viewButtons.forEach(function (btn) {
    btn.addEventListener("click", function () {
      applyView(btn.getAttribute("data-view-target"));
    });
  });

  // 支持 #ready / #loading / #empty / #error 直接打开某一形态（截图采集与审阅用）
  var initial = (window.location.hash || "").replace("#", "").split("&")[0];
  if (["ready", "loading", "empty", "error"].indexOf(initial) >= 0) {
    applyView(initial);
  }

  /* ================================================== 左列：数据驱动列表 + 分页 */

  var tbody = document.querySelector(".queue-table tbody");
  var totalSlot = document.querySelector(".queue__total");
  var countBadge = document.querySelector(".count-badge");
  var pager = document.querySelector(".pager");

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  function renderPage() {
    if (!tbody) return;
    tbody.textContent = "";
    var start = (currentPage - 1) * PAGE_SIZE;
    var pageItems = QUEUE_DATA.slice(start, start + PAGE_SIZE); // 按页取
    pageItems.forEach(function (item, idx) {
      var tr = el("tr", "queue-row");
      tr.tabIndex = 0;
      tr.setAttribute("aria-selected", "false");
      tr.setAttribute("data-req", item.req);
      tr.setAttribute("data-org", item.org);
      tr.setAttribute("data-time", item.time);
      tr.setAttribute("data-missing", String(item.missing));
      tr.setAttribute("data-state", item.state);

      var tdReq = el("td");
      tdReq.appendChild(el("span", "mono", item.req));
      tdReq.appendChild(el("span", "cell-sub mono", item.time.slice(5)));
      var tdOrg = el("td", "ellipsis", item.org);
      tdOrg.title = item.org;
      var tdNum = el("td", "num", String(item.missing)); // 数值右对齐 tabular-nums
      var tdState = el("td");
      tdState.appendChild(
        el("span", "pill " + (item.state === "待补件" ? "pill--warning" : "pill--info"), item.state)
      );

      tr.appendChild(tdReq);
      tr.appendChild(tdOrg);
      tr.appendChild(tdNum);
      tr.appendChild(tdState);
      tr.addEventListener("click", function () {
        selectRow(tr);
      });
      tr.addEventListener("keydown", function (ev) {
        if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          selectRow(tr);
        }
      });
      tbody.appendChild(tr);
    });
    renderPager();
    renderFooter();
  }

  function totalPages() {
    return Math.max(1, Math.ceil(QUEUE_DATA.length / PAGE_SIZE));
  }

  function renderPager() {
    if (!pager) return;
    var tp = totalPages();
    pager.textContent = "";
    var prev = el("button", "iconbtn iconbtn--sm");
    prev.type = "button";
    prev.setAttribute("aria-label", "上一页");
    prev.disabled = currentPage <= 1;
    prev.innerHTML =
      '<svg class="icon" aria-hidden="true"><use href="#icon-chevron-left"/></svg>';
    prev.addEventListener("click", function () {
      if (currentPage > 1) {
        currentPage--;
        renderPage();
      }
    });
    pager.appendChild(prev);

    // 页码（最多显示 5 个窗口）
    var from = Math.max(1, currentPage - 2);
    var to = Math.min(tp, from + 4);
    from = Math.max(1, to - 4);
    for (var p = from; p <= to; p++) {
      var page = el("span", "pager__page" + (p === currentPage ? " is-current" : ""), String(p));
      (function (pageNum) {
        page.addEventListener("click", function () {
          currentPage = pageNum;
          renderPage();
        });
      })(p);
      pager.appendChild(page);
    }

    var next = el("button", "iconbtn iconbtn--sm");
    next.type = "button";
    next.setAttribute("aria-label", "下一页");
    next.disabled = currentPage >= tp;
    next.innerHTML =
      '<svg class="icon" aria-hidden="true"><use href="#icon-chevron-right"/></svg>';
    next.addEventListener("click", function () {
      if (currentPage < tp) {
        currentPage++;
        renderPage();
      }
    });
    pager.appendChild(next);
  }

  function renderFooter() {
    if (totalSlot) {
      totalSlot.textContent =
        "共 " + QUEUE_DATA.length + " 条 · 每页 " + PAGE_SIZE + " 条";
    }
    if (countBadge) {
      countBadge.textContent = String(QUEUE_DATA.length);
    }
  }

  /* ================================================== 右列：选中行 → 侧栏头信息 */

  var slots = {
    req: document.querySelector('[data-slot="req"]'),
    org: document.querySelector('[data-slot="org"]'),
    time: document.querySelector('[data-slot="time"]'),
    state: document.querySelector('[data-slot="state"]'),
  };

  function selectRow(row) {
    Array.prototype.slice.call(document.querySelectorAll(".queue-row")).forEach(function (item) {
      item.classList.remove("is-selected");
      item.setAttribute("aria-selected", "false");
    });
    row.classList.add("is-selected");
    row.setAttribute("aria-selected", "true");

    if (slots.req) slots.req.textContent = row.getAttribute("data-req") || "";
    if (slots.org) slots.org.textContent = row.getAttribute("data-org") || "";
    if (slots.time) slots.time.textContent = row.getAttribute("data-time") || "";
    if (slots.state) {
      var state = row.getAttribute("data-state") || "";
      slots.state.textContent = state;
      slots.state.className =
        state === "待补件" ? "pill pill--warning" : "pill pill--info";
    }
    // 选中某件 → 重置该件的缺项确认闸门（逐件独立）
    resetGate();
  }

  /* ================================================== 写回闸门联动（任务 53/58） */

  var findingsList = document.querySelector(".findings");
  var writebackBtn = document.querySelector('.view--foot[data-variant="ready"] .btn--primary');
  var gateHint = document.querySelector('[data-slot="hint"]');

  // 缺项数据（与静态 HTML 同构；blocking = 阻断级才锁写回）
  var FINDINGS = [
    { rule: "R1", path: "invitation.invited_physician.title", blocking: true },
    { rule: "R2", path: "decision.return_reason", blocking: true },
    { rule: "R4", path: "lab_items[].report_no", blocking: false },
  ];

  function resetGate() {
    // 重新绑定每条缺项的确认 / 忽略控件与闸门状态
    if (!findingsList) return;
    var items = Array.prototype.slice.call(findingsList.querySelectorAll(".finding"));
    items.forEach(function (finding, idx) {
      var meta = FINDINGS[idx] || { blocking: false };
      finding.classList.remove("is-confirmed", "is-ignored");
      // 移除旧控件（重渲染幂等）
      Array.prototype.slice.call(finding.querySelectorAll(".finding__actions, .finding__reason")).forEach(function (n) {
        n.remove();
      });
      var stateEl = finding.querySelector(".finding__state");
      if (stateEl) {
        stateEl.textContent = "待确认";
        stateEl.className = "finding__state";
      }

      // 确认 / 忽略按钮
      var actions = el("div", "finding__actions");
      var confirmBtn = el("button", "btn btn--xs btn--secondary", "确认");
      confirmBtn.type = "button";
      var ignoreBtn = el("button", "btn btn--xs btn--ghost", "忽略");
      ignoreBtn.type = "button";

      // 忽略理由输入（必填）
      var reasonWrap = el("div", "finding__reason");
      var reasonInput = el("input", "input");
      reasonInput.type = "text";
      reasonInput.placeholder = "忽略理由（必填）";
      reasonInput.setAttribute("aria-label", "忽略理由");
      var reasonSubmit = el("button", "btn btn--xs btn--secondary", "留下理由并忽略");
      reasonSubmit.type = "button";
      reasonWrap.appendChild(reasonInput);
      reasonWrap.appendChild(reasonSubmit);

      confirmBtn.addEventListener("click", function () {
        markFinding(finding, stateEl, "confirmed", "已确认");
      });
      ignoreBtn.addEventListener("click", function () {
        reasonWrap.classList.toggle("is-open");
        if (reasonWrap.classList.contains("is-open")) reasonInput.focus();
      });
      reasonSubmit.addEventListener("click", function () {
        var reason = reasonInput.value.trim();
        if (!reason) {
          reasonInput.focus();
          showToast("error", "忽略必须留理由", "理由必填——不静默忽略（进写回 payload 与审计链）");
          return;
        }
        markFinding(finding, stateEl, "ignored", "已忽略：" + reason);
        reasonWrap.classList.remove("is-open");
      });

      actions.appendChild(confirmBtn);
      actions.appendChild(ignoreBtn);
      finding.appendChild(actions);
      finding.appendChild(reasonWrap);
    });
    updateGate();
  }

  function markFinding(finding, stateEl, cls, label) {
    finding.classList.remove("is-confirmed", "is-ignored");
    finding.classList.add("is-" + cls);
    if (stateEl) {
      stateEl.textContent = label;
      stateEl.className = "finding__state finding__state--" + cls;
    }
    updateGate();
  }

  function gateState() {
    // 全部阻断项缺项被处理（确认或忽略）才解锁
    if (!findingsList) return { unlocked: false, remaining: 0 };
    var items = Array.prototype.slice.call(findingsList.querySelectorAll(".finding"));
    var remaining = 0;
    items.forEach(function (finding, idx) {
      var meta = FINDINGS[idx] || { blocking: false };
      if (meta.blocking && !finding.classList.contains("is-confirmed") && !finding.classList.contains("is-ignored")) {
        remaining++;
      }
    });
    var degraded = body.hasAttribute("data-degraded") && body.getAttribute("data-degraded") !== "false";
    return { unlocked: remaining === 0 && !degraded, remaining: remaining, degraded: degraded };
  }

  function updateGate() {
    var gs = gateState();
    if (writebackBtn) {
      writebackBtn.disabled = !gs.unlocked;
    }
    if (gateHint) {
      if (gs.degraded) {
        gateHint.textContent = "降级态：模型未参与 · 映射项需人工确认后才解锁写回";
        gateHint.parentElement.classList.remove("gate-hint--ready");
        gateHint.parentElement.classList.add("gate-hint");
      } else if (gs.unlocked) {
        gateHint.textContent = "阻断缺项已逐条处理 · 写回已解锁";
        gateHint.parentElement.classList.add("gate-hint--ready");
      } else {
        gateHint.textContent =
          "还有 " + gs.remaining + " 条阻断缺项待确认——逐条确认（或忽略并留理由）后才解锁写回";
        gateHint.parentElement.classList.remove("gate-hint--ready");
      }
    }
    // 降级紫条显隐
    var banner = document.querySelector(".degraded-banner");
    if (banner) banner.hidden = !gs.degraded;
  }

  /* ================================================== 反馈提示（toast，3 秒自动收起） */

  var toastStack = null;
  function ensureToastStack() {
    if (toastStack) return toastStack;
    toastStack = el("div", "toast-stack");
    toastStack.setAttribute("role", "status");
    toastStack.setAttribute("aria-live", "polite");
    body.appendChild(toastStack);
    return toastStack;
  }

  function showToast(kind, title, desc, withRetry) {
    var stack = ensureToastStack();
    var toast = el("div", "toast toast--" + kind);
    var iconId = kind === "success" ? "icon-check-circle" : "icon-x-circle";
    var iconWrap = el("span");
    iconWrap.innerHTML =
      '<svg class="icon" aria-hidden="true"><use href="#' + iconId + '"/></svg>';
    var bodyWrap = el("div", "toast__body");
    bodyWrap.appendChild(el("div", "toast__title", title));
    if (desc) bodyWrap.appendChild(el("div", "toast__desc", desc));
    toast.appendChild(iconWrap);
    toast.appendChild(bodyWrap);

    if (withRetry) {
      var retry = el("button", "btn btn--xs btn--secondary toast__retry", "重试");
      retry.type = "button";
      retry.addEventListener("click", function () {
        toast.classList.remove("is-visible");
        setTimeout(function () {
          toast.remove();
        }, 200);
        triggerWriteback();
      });
      toast.appendChild(retry);
    }

    stack.appendChild(toast);
    // 入场
    requestAnimationFrame(function () {
      toast.classList.add("is-visible");
    });
    // 3 秒自动收起
    setTimeout(function () {
      toast.classList.remove("is-visible");
      setTimeout(function () {
        toast.remove();
      }, 250);
    }, 3000);
  }

  /* ================================================== 写回触发（命令层口径） */

  function triggerWriteback() {
    var gs = gateState();
    if (!gs.unlocked) {
      showToast("error", "写回未解锁", gs.degraded ? "降级态需逐条确认映射项" : "还有阻断缺项待确认");
      return;
    }
    // 演示：成功回执（真实写回由核心库 WritebackClient 承担，带幂等键与确认闸门）
    showToast("success", "写回成功", "回执号 RCPT-20261123-014 · 状态已推进（只在回执成功后）");
  }

  if (writebackBtn) {
    writebackBtn.addEventListener("click", triggerWriteback);
  }

  /* ================================================== 初始化 */

  // 降级紫条（默认隐藏；data-degraded="true" 或演示切换时显示）
  (function ensureDegradedBanner() {
    var panelBody = document.querySelector('.panel__body .view[data-variant="ready"]');
    if (!panelBody || panelBody.querySelector(".degraded-banner")) return;
    var banner = el("div", "degraded-banner");
    banner.hidden = true;
    banner.innerHTML =
      '<svg class="icon" aria-hidden="true"><use href="#icon-info"/></svg>' +
      "模型未参与 · 映射项需人工确认（降级态保持禁用写回）";
    panelBody.insertBefore(banner, panelBody.firstChild);
  })();

  // 演示切换降级态（截图采集：?degraded=1 或点击紫条切换）
  if (/[?&]degraded=1/.test(window.location.search)) {
    body.setAttribute("data-degraded", "true");
  }

  renderPage();
  resetGate();
  updateGate();

  // 选中首行（默认打开第一件）
  var firstRow = document.querySelector(".queue-row");
  if (firstRow) selectRow(firstRow);
})();