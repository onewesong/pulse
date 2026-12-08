const alerts = {
  tab: "rules",
  data: null,
  containers: [],
  ruleId: null,
  channelId: null,
  inlineChannel: false,
  loadSequence: 0,
};

const ruleLabels = {
  host_cpu: "主机 CPU",
  host_memory: "主机内存",
  container_cpu: "容器 CPU",
  container_memory: "容器内存",
  oom: "OOM",
  non_zero_exit: "非零退出",
};

async function alertRequest(path = "", body, method = body ? "POST" : "GET") {
  const headers = { Accept: "application/json" };
  if (body) headers["Content-Type"] = "application/json";
  const response = await fetch("/api/v1/alerts" + path, {
    method,
    headers,
    body: body ? JSON.stringify(body) : undefined,
  });
  const result = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(result.message || `请求失败（${response.status}）`);
  }
  return result;
}

async function refreshAlerts() {
  const sequence = ++alerts.loadSequence;
  try {
    const [data, containers] = await Promise.all([
      alertRequest(),
      api("/api/v1/containers").catch(() => null),
    ]);
    if (sequence !== alerts.loadSequence) return;
    alerts.data = data;
    if (containers) alerts.containers = containers.containers;
    renderAlerts();
  } catch (error) {
    if (sequence === alerts.loadSequence) $("alerts-access").textContent = error.message;
  }
}

async function refreshAlertsStatus() {
  try {
    const status = await api("/api/v1/system/status");
    if (location.pathname === "/alerts") renderStatus(status);
  } catch (error) {
    if (location.pathname === "/alerts") setStatus(false, error.message);
  }
}

function renderAlerts() {
  const { admin_configured, self_use, can_edit, rules, channels } = alerts.data;
  $("alert-login").classList.toggle("hidden", can_edit || !admin_configured);
  $("alert-logout").classList.toggle("hidden", !admin_configured || !can_edit);
  $("alert-add").classList.toggle("hidden", !can_edit);
  let accessNote = "";
  if (self_use) accessNote = "自用模式已启用，可直接管理告警。";
  else if (!admin_configured) accessNote = "部署时尚未设置管理员账号。当前可查看告警配置。";
  else if (!can_edit) accessNote = "当前为只读视图。登录管理员账号后可修改配置。";
  $("alerts-access").textContent = accessNote;

  $("alert-rules").innerHTML = rules.length
    ? `<ul class="alert-records" aria-label="告警规则">${rules.map(rule => {
      const channel = channels.find(item => item.id === rule.channel_id);
      const container = alerts.containers.find(item => item.docker_id === rule.container_id);
      const target = rule.kind.startsWith("host_")
        ? ""
        : container?.name || rule.container_id?.slice(0, 12) || "所有容器";
      const condition = rule.threshold == null
        ? ruleLabels[rule.kind]
        : `${ruleLabels[rule.kind]} > ${rule.threshold}% · 持续 ${rule.duration_seconds} 秒`;
      const state = !rule.enabled
        ? ["已停用", "muted"]
        : !rule.channel_enabled ? ["渠道已停用", "warning"] : ["已启用", "enabled"];
      return alertRow({
        id: rule.id,
        type: "rule",
        name: rule.name,
        subtitle: [target, condition].filter(Boolean).join(" · "),
        destination: channel?.name,
        state,
        canEdit: can_edit,
      });
    }).join("")}</ul>`
    : alertEmpty("暂无告警规则", can_edit ? "新建一条规则，选择触发条件和通知渠道。" : "");

  $("alert-channels").innerHTML = channels.length
    ? `<ul class="alert-records" aria-label="通知渠道">${channels.map(channel => alertRow({
      id: channel.id,
      type: "channel",
      name: channel.name,
      subtitle: "企业微信群机器人",
      state: channel.enabled ? ["已启用", "enabled"] : ["已停用", "muted"],
      canEdit: can_edit,
    })).join("")}</ul>`
    : alertEmpty("暂无通知渠道", can_edit ? "添加一个企业微信群机器人渠道，以便规则选择。" : "");
}

function alertRow({ id, type, name, subtitle, destination, state, canEdit }) {
  const edit = canEdit
    ? `<button class="button secondary" type="button" data-alert-edit="${type}" data-id="${id}" aria-label="编辑 ${esc(name)}">编辑</button>`
    : "";
  return `<li class="alert-record">
    <div class="alert-record-main"><strong>${esc(name)}</strong><span>${esc(subtitle)}</span></div>
    ${destination ? `<span class="alert-destination">${esc(destination)}</span>` : ""}
    <span class="alert-state ${state[1]}">${state[0]}</span>
    ${edit}
  </li>`;
}

function alertEmpty(title, description) {
  return `<div class="alert-empty"><strong>${title}</strong>${description ? `<p>${description}</p>` : ""}</div>`;
}

function setAlertTab(tab) {
  alerts.tab = tab;
  for (const name of ["rules", "channels"]) {
    const active = name === tab;
    $(`${name}-tab`).setAttribute("aria-pressed", String(active));
    $(`alert-${name}`).classList.toggle("hidden", !active);
  }
  $("alert-add").textContent = tab === "rules" ? "新建规则" : "新建渠道";
}

function feedback(form, message = "", failed = false) {
  const details = form.querySelector(".alert-form-feedback");
  details.textContent = message;
  details.classList.toggle("failed", failed);
}

async function runAlertForm(form, work) {
  const buttons = Array.from(form.querySelectorAll("button"));
  buttons.forEach(button => { button.disabled = true; });
  feedback(form);
  try {
    await work();
  } catch (error) {
    feedback(form, error.message, true);
  } finally {
    buttons.forEach(button => { button.disabled = false; });
  }
}

function closeAlertDialogs() {
  for (const dialog of $("alerts-page").querySelectorAll("dialog[open]")) dialog.close();
}

function updateRuleFields() {
  const fields = $("alert-rule-form").elements;
  const isMetric = fields.type.value === "metric";
  const isContainer = !isMetric || fields.metric.value.startsWith("container_");
  $("alert-metric-fields").classList.toggle("hidden", !isMetric);
  $("alert-event-field").classList.toggle("hidden", isMetric);
  $("alert-container-field").classList.toggle("hidden", !isContainer);
  fields.threshold.disabled = !isMetric;
  fields.duration.disabled = !isMetric;
  if (fields.metric.value === "container_cpu") fields.threshold.removeAttribute("max");
  else fields.threshold.max = 100;
}

function populateChannels(select, selected) {
  const channels = alerts.data?.channels || [];
  const placeholder = new Option("请选择渠道", "");
  placeholder.disabled = true;
  select.replaceChildren(placeholder, ...channels.map(channel => new Option(
    channel.enabled ? channel.name : `${channel.name}（已停用）`,
    String(channel.id),
  )));
  select.value = selected == null ? "" : String(selected);
}

function openRule(rule) {
  const form = $("alert-rule-form");
  form.reset();
  feedback(form);
  alerts.ruleId = rule?.id ?? null;
  $("alert-rule-title").textContent = rule ? "编辑规则" : "新建规则";
  const fields = form.elements;
  const event = rule?.threshold == null && Boolean(rule);
  fields.type.value = event ? "event" : "metric";
  fields.name.value = rule?.name ?? "";
  fields.enabled.checked = rule?.enabled ?? true;
  if (event) {
    fields.event.value = rule.kind;
  } else if (rule) {
    fields.metric.value = rule.kind;
    fields.threshold.value = rule.threshold;
    fields.duration.value = rule.duration_seconds;
  }
  const containerOptions = alerts.containers.map(item => new Option(item.name, item.docker_id));
  if (rule?.container_id && !alerts.containers.some(item => item.docker_id === rule.container_id)) {
    containerOptions.push(new Option(`历史容器 · ${rule.container_id.slice(0, 12)}`, rule.container_id));
  }
  fields.container.replaceChildren(new Option("所有容器", ""), ...containerOptions);
  fields.container.value = rule?.container_id ?? "";
  const defaultChannel = alerts.data.channels.length === 1 ? alerts.data.channels[0].id : null;
  populateChannels(fields.channel, rule?.channel_id ?? defaultChannel);
  updateRuleFields();
  $("alert-rule-dialog").showModal();
}

function openChannel(channel, inline = false) {
  const form = $("alert-channel-form");
  form.reset();
  feedback(form);
  alerts.channelId = channel?.id ?? null;
  alerts.inlineChannel = inline;
  $("alert-channel-title").textContent = channel ? "编辑渠道" : "新建渠道";
  form.elements.name.value = channel?.name ?? "";
  form.elements.enabled.checked = channel?.enabled ?? true;
  form.elements.webhook.required = !channel;
  $("alert-webhook-help").textContent = channel
    ? "留空保留已保存的 Webhook 地址。"
    : "在企业微信群内复制机器人的 Webhook 地址。";
  $("alert-channel-dialog").showModal();
}

function initAlerts() {
  $("rules-tab").addEventListener("click", () => setAlertTab("rules"));
  $("channels-tab").addEventListener("click", () => setAlertTab("channels"));
  $("alert-add").addEventListener("click", () => {
    if (alerts.tab === "rules") openRule();
    else openChannel();
  });
  $("alerts-page").addEventListener("click", event => {
    const button = event.target.closest("[data-alert-edit], [data-alert-close]");
    if (!button) return;
    if (button.hasAttribute("data-alert-close")) {
      button.closest("dialog").close();
    } else if (button.dataset.alertEdit === "rule") {
      openRule(alerts.data.rules.find(item => item.id === Number(button.dataset.id)));
    } else {
      openChannel(alerts.data.channels.find(item => item.id === Number(button.dataset.id)));
    }
  });

  $("alert-login").addEventListener("click", () => {
    const form = $("alert-login-form");
    form.reset();
    feedback(form);
    $("alert-login-dialog").showModal();
  });
  $("alert-login-form").addEventListener("submit", event => {
    event.preventDefault();
    const form = event.currentTarget;
    void runAlertForm(form, async () => {
      await alertRequest("/admin", {
        username: form.elements.username.value,
        password: form.elements.password.value,
      });
      form.reset();
      $("alert-login-dialog").close();
      await refreshAlerts();
    });
  });
  $("alert-logout").addEventListener("click", async () => {
    try {
      await alertRequest("/admin/logout", {});
      await refreshAlerts();
    } catch (error) {
      notify(error.message);
    }
  });

  const ruleForm = $("alert-rule-form");
  ruleForm.elements.type.addEventListener("change", updateRuleFields);
  ruleForm.elements.metric.addEventListener("change", updateRuleFields);
  $("alert-inline-channel").addEventListener("click", () => openChannel(null, true));
  ruleForm.addEventListener("submit", event => {
    event.preventDefault();
    void runAlertForm(ruleForm, async () => {
      const fields = ruleForm.elements;
      const isMetric = fields.type.value === "metric";
      const kind = isMetric ? fields.metric.value : fields.event.value;
      const path = alerts.ruleId == null ? "/rules" : `/rules/${alerts.ruleId}`;
      await alertRequest(path, {
        name: fields.name.value,
        kind,
        container_id: kind.startsWith("host_") ? null : fields.container.value || null,
        threshold: isMetric ? fields.threshold.valueAsNumber : null,
        duration_seconds: isMetric ? fields.duration.valueAsNumber : null,
        channel_id: Number(fields.channel.value),
        enabled: fields.enabled.checked,
      }, alerts.ruleId == null ? "POST" : "PUT");
      $("alert-rule-dialog").close();
      await refreshAlerts();
      notify("规则已保存");
    });
  });

  const channelForm = $("alert-channel-form");
  channelForm.addEventListener("submit", event => {
    event.preventDefault();
    void runAlertForm(channelForm, async () => {
      const id = alerts.channelId;
      const path = id == null ? "/channels" : `/channels/${id}`;
      const result = await alertRequest(path, {
        name: channelForm.elements.name.value,
        webhook: channelForm.elements.webhook.value.trim() || null,
        enabled: channelForm.elements.enabled.checked,
      }, id == null ? "POST" : "PUT");
      channelForm.elements.webhook.value = "";
      $("alert-channel-dialog").close();
      await refreshAlerts();
      if (alerts.inlineChannel && $("alert-rule-dialog").open) {
        populateChannels(ruleForm.elements.channel, result.id);
      }
      notify("渠道已保存");
    });
  });
  $("alert-channel-test").addEventListener("click", () => {
    void runAlertForm(channelForm, async () => {
      const result = await alertRequest("/channels/test", {
        id: alerts.channelId,
        webhook: channelForm.elements.webhook.value.trim() || null,
      });
      feedback(channelForm, result.message);
    });
  });

  for (const dialog of $("alerts-page").querySelectorAll("dialog")) {
    dialog.addEventListener("cancel", event => {
      if (dialog.querySelector("button:disabled")) event.preventDefault();
    });
  }
  $("alert-channel-dialog").addEventListener("close", () => { channelForm.elements.webhook.value = ""; });
  $("alert-login-dialog").addEventListener("close", () => { $("alert-login-form").elements.password.value = ""; });
}
