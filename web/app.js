const app={containers:[],range:3600000,systemRange:3600000,detailId:null,timer:null,logController:null,logLines:0,logAutoScroll:true,logVisible:false,systemMetrics:null,sort:{key:"cpu_percent",direction:"desc"},stateFilter:"running"};
const $=id=>document.getElementById(id);
const esc=value=>String(value??"").replace(/[&<>'"]/g,char=>({"&":"&amp;","<":"&lt;",">":"&gt;","'":"&#39;",'"':"&quot;"}[char]));
const fmtPct=value=>value==null?"—":`${value.toFixed(value>=10?1:2)}%`;
const fmtBytes=value=>{if(value==null)return"—";const units=["B","KiB","MiB","GiB","TiB"];let index=0;let n=Number(value);while(Math.abs(n)>=1024&&index<units.length-1){n/=1024;index++}return`${n.toFixed(index?1:0)} ${units[index]}`};
const fmtRate=value=>value==null?"—":`${fmtBytes(value)}/s`;
const fmtTime=value=>value?new Date(value).toLocaleString("zh-CN",{hour12:false}):"—";

async function api(path){const response=await fetch(path,{headers:{Accept:"application/json"}});const body=await response.json().catch(()=>({}));if(!response.ok)throw new Error(body.message||`请求失败 (${response.status})`);return body}
function notify(message){const toast=$("toast");toast.textContent=message;toast.classList.remove("hidden");clearTimeout(toast.timer);toast.timer=setTimeout(()=>toast.classList.add("hidden"),5000)}

async function refreshDashboard(){
  try{
    const [list,status]=await Promise.all([api("/api/v1/containers"),api("/api/v1/system/status")]);
    app.containers=list.containers;renderStatus(status);renderSummary();renderRows();
    try{const to=Date.now(),system=await api(`/api/v1/system/metrics?from=${to-3600000}&to=${to}`);renderSystemMetrics(system)}catch(error){app.systemMetrics=null;$("tcp-total").textContent="—"}
    $("last-updated").textContent=`最后刷新 ${fmtTime(list.generated_at_ms)}`;
  }catch(error){setStatus(false,error.message);notify(error.message)}
}
const fmtCount=value=>value==null?"—":Number(value).toLocaleString("zh-CN");
function renderSystemMetrics(response){
  app.systemMetrics=response;
  const current=response.current;
  $("cpu-total").textContent=fmtPct(current?.cpu_percent);
  $("memory-total").textContent=fmtBytes(current?.memory_used_bytes);
  $("tcp-total").textContent=fmtCount(current?.tcp_total);
  if(!$('system-page').classList.contains("hidden"))renderSystemCharts(response);
}
function renderSystemCharts(response){
  drawChart($("system-cpu-chart"),response.points,[{key:"cpu_percent",color:"#52e5b5",name:"CPU",format:fmtPct}]);
  drawChart($("system-memory-chart"),response.points,[
    {key:"memory_used_bytes",color:"#6aa9ff",name:"已使用",format:fmtBytes},
    {key:"memory_total_bytes",color:"#44536d",name:"总量",format:fmtBytes},
  ]);
  drawChart($("system-tcp-chart"),response.points,[
    {key:"tcp_total",color:"#52e5b5",name:"总数",format:fmtCount},
    {key:"tcp_established",color:"#6aa9ff",name:"已建立",format:fmtCount},
    {key:"tcp_time_wait",color:"#ffbe63",name:"TIME_WAIT",format:fmtCount},
  ]);
}
function renderStatus(status){setStatus(status.collector.docker_connected,status.collector.docker_connected?`采集正常 · ${status.collector_interval_seconds} 秒`:(status.collector.last_error||"容器运行时暂时不可用"));$("running-count").textContent=status.running_containers;$("stopped-count").textContent=status.stopped_containers}
function setStatus(ok,text){$("status-dot").className=`status-dot ${ok?"ok":"error"}`;$("status-text").textContent=text}
function renderSummary(){}
function renderRows(){
  syncStateFilter();const query=$("search-input").value.trim().toLowerCase();const rows=sortContainers(app.containers.filter(item=>(!app.stateFilter||item.state===app.stateFilter)&&`${item.name} ${item.image} ${item.docker_id}`.toLowerCase().includes(query)));
  $("container-rows").innerHTML=rows.length?rows.map(item=>`<tr data-id="${esc(item.docker_id)}"><td><div class="container-name"><strong>${esc(item.name)}</strong><small>${esc(item.image)} · ${esc(item.docker_id.slice(0,12))}</small></div></td><td><span class="state-pill ${esc(item.state)}">${esc(item.state)}</span></td><td class="metric-value" title="${esc(item.status)}">${esc(fmtRuntime(item))}</td><td class="metric-value">${fmtPct(item.cpu_percent)}</td><td class="metric-value">${fmtBytes(item.memory_working_set_bytes)} <small>${fmtPct(item.memory_percent)}</small></td><td class="metric-value">${fmtBytes(item.network_rx_bytes)} / ${fmtBytes(item.network_tx_bytes)}</td><td class="metric-value">${fmtBytes(item.block_read_bytes)} / ${fmtBytes(item.block_write_bytes)}</td><td class="metric-value">${item.pids??"—"}</td></tr>`).join(""):`<tr><td colspan="8" class="empty">${query?"没有匹配的容器":"尚未采集到容器，请检查运行时连接"}</td></tr>`;
  document.querySelectorAll("#container-rows tr[data-id]").forEach(row=>row.addEventListener("click",()=>navigate(`/containers/${row.dataset.id}`)));
}
function syncStateFilter(){
  const select=$("state-filter"),states=[...new Set(app.containers.map(item=>item.state).filter(Boolean))].sort(collator.compare);const selected=app.stateFilter;
  select.innerHTML=["<option value=\"\">全部状态</option>",...states.map(state=>`<option value="${esc(state)}">${esc(state.toUpperCase())}</option>`)].join("");
  if(!states.includes(selected)&&selected)select.insertAdjacentHTML("beforeend",`<option value="${esc(selected)}">${esc(selected.toUpperCase())}</option>`);
  select.value=selected;
}
const collator=new Intl.Collator("zh-CN",{numeric:true,sensitivity:"base"});
function sortValue(item,key){
  if(key==="name")return item.name;
  if(key==="state")return item.state;
  if(key==="runtime")return item.state==="running"?Number(item.docker_created_at_ms):null;
  if(key==="network")return sumMetrics(item.network_rx_bytes,item.network_tx_bytes);
  if(key==="block")return sumMetrics(item.block_read_bytes,item.block_write_bytes);
  return item[key];
}
function sumMetrics(...values){return values.every(value=>value!=null)?values.reduce((sum,value)=>sum+Number(value),0):null}
function sortContainers(containers){
  const {key,direction}=app.sort;const multiplier=direction==="asc"?1:-1;
  return containers.slice().sort((left,right)=>{
    const a=sortValue(left,key),b=sortValue(right,key);const missingA=a==null||Number.isNaN(a),missingB=b==null||Number.isNaN(b);
    if(missingA||missingB)return missingA===missingB?collator.compare(left.name,right.name):missingA?1:-1;
    const order=typeof a==="string"?collator.compare(a,b):a-b;
    return order*multiplier||collator.compare(left.name,right.name);
  });
}
function updateSortHeaders(){
  document.querySelectorAll("[data-sort-column]").forEach(header=>{const active=header.dataset.sortColumn===app.sort.key;header.setAttribute("aria-sort",active?(app.sort.direction==="asc"?"ascending":"descending"):"none");header.querySelector(".sort-indicator").textContent=active?(app.sort.direction==="asc"?"↑":"↓"):"↕"});
}
function setSort(key){app.sort=app.sort.key===key?{key,direction:app.sort.direction==="asc"?"desc":"asc"}:{key,direction:"asc"};updateSortHeaders();renderRows()}
function fmtRuntime(item){
  if(item.state!=="running")return "—";
  const createdAt=Number(item.docker_created_at_ms);const fallback=Number.isFinite(createdAt)&&createdAt>0?fmtDuration(Date.now()-createdAt):null;
  const uptime=item.status.match(/\bup\s+(.+?)(?:\s+\(|$)/i)?.[1]?.trim();if(!uptime)return fallback||"运行中";
  const exact=uptime.match(/^(\d+)\s+(second|minute|hour|day|week|month|year)s?$/i);if(exact){const units={second:"秒",minute:"分钟",hour:"小时",day:"天",week:"周",month:"个月",year:"年"};return `${exact[1]} ${units[exact[2].toLowerCase()]}`}
  if(/^less than a second$/i.test(uptime))return "不足 1 秒";
  if(/^about an? hour$/i.test(uptime))return "约 1 小时";
  if(/^about a minute$/i.test(uptime))return "约 1 分钟";
  return fallback||uptime;
}
function fmtDuration(milliseconds){
  const seconds=Math.max(0,Math.floor(milliseconds/1000));const units=[[31536000,"年"],[2592000,"个月"],[604800,"周"],[86400,"天"],[3600,"小时"],[60,"分钟"],[1,"秒"]];const [size,label]=units.find(([size])=>seconds>=size)||units[units.length-1];return `${Math.floor(seconds/size)} ${label}`;
}

function navigate(path){history.pushState({},"",path);route()}
function route(){
  const match=location.pathname.match(/^\/containers\/([a-f0-9]+)$/i);clearInterval(app.timer);hideLogs();
  $("dashboard-page").classList.add("hidden");$("system-page").classList.add("hidden");$("detail-page").classList.add("hidden");
  const alertsActive=location.pathname==="/alerts";
  $("alerts-page").classList.toggle("hidden",!alertsActive);
  if(alertsActive){
    app.detailId=null;
    $("alerts-nav").setAttribute("aria-current","page");
    document.title="告警 · Pulse";
    refreshAlerts();
    refreshAlertsStatus();
    app.timer=setInterval(refreshAlertsStatus,15000);
    return;
  }
  $("alerts-nav").removeAttribute("aria-current");
  closeAlertDialogs();
  if(match){app.detailId=match[1];$("detail-page").classList.remove("hidden");refreshDetail();app.timer=setInterval(refreshDetail,15000)}
  else if(location.pathname==="/system"){app.detailId=null;$("system-page").classList.remove("hidden");refreshSystemDashboard();app.timer=setInterval(refreshSystemDashboard,15000)}
  else{app.detailId=null;$("dashboard-page").classList.remove("hidden");refreshDashboard();app.timer=setInterval(refreshDashboard,15000)}
}
async function refreshSystemDashboard(){
  const to=Date.now(),from=to-app.systemRange;
  try{const response=await api(`/api/v1/system/metrics?from=${from}&to=${to}`);renderSystemMetrics(response);$("system-latest").innerHTML=[card("CPU",fmtPct(response.current?.cpu_percent),"主机使用率"),card("内存",fmtBytes(response.current?.memory_used_bytes),fmtPct(response.current?.memory_percent)),card("TCP 连接",fmtCount(response.current?.tcp_total),"主机总量")].join("");renderSystemCharts(response)}catch(error){notify(error.message)}
}
async function refreshDetail(){
  const to=Date.now(),from=to-app.range,id=app.detailId,params=`from=${from}&to=${to}`;
  try{
    const [metrics,events]=await Promise.all([api(`/api/v1/containers/${id}/metrics?${params}`),api(`/api/v1/containers/${id}/events?${params}`)]);
    renderDetail(metrics,events);setStatus(true,"指标页面已刷新")
  }catch(error){notify(error.message);setStatus(false,error.message)}
}
function renderDetail(response,eventResponse){
  const item=response.container,points=response.points;document.title=`${item.name} · Pulse`;$("detail-name").textContent=item.name;$("detail-state").textContent=item.state;$("detail-state").className=`state-pill ${item.state}`;$("detail-meta").textContent=`${item.image} · ${item.docker_id.slice(0,12)} · 最后出现 ${fmtTime(item.last_seen_at_ms)}`;
  $("detail-latest").innerHTML=[card("CPU",fmtPct(item.cpu_percent),"当前采样"),card("内存",fmtBytes(item.memory_working_set_bytes),fmtPct(item.memory_percent)),card("网络累计",`${fmtBytes(item.network_rx_bytes)} / ${fmtBytes(item.network_tx_bytes)}`,"接收 / 发送"),card("进程数",item.pids??"—","PID")].join("");
  drawChart($("cpu-chart"),points,[{key:"cpu_percent",color:"#52e5b5",name:"CPU",format:fmtPct}]);
  drawChart($("memory-chart"),points,[{key:"memory_working_set_bytes",color:"#6aa9ff",name:"工作集",format:fmtBytes},{key:"memory_limit_bytes",color:"#44536d",name:"限制",format:fmtBytes}]);
  drawChart($("network-chart"),points,[{key:"network_rx_bytes_per_second",color:"#52e5b5",name:"接收",format:fmtRate},{key:"network_tx_bytes_per_second",color:"#6aa9ff",name:"发送",format:fmtRate}]);
  drawChart($("block-chart"),points,[{key:"block_read_bytes_per_second",color:"#ffbe63",name:"读取",format:fmtRate},{key:"block_write_bytes_per_second",color:"#d781ff",name:"写入",format:fmtRate}]);
  renderEvents(eventResponse.events);$("analysis-link").href=`/api/v1/analysis/context?container_ids=${item.docker_id}&from=${response.from_ms}&to=${response.to_ms}`;
}
const card=(label,value,small)=>`<article class="stat-card"><span>${esc(label)}</span><strong>${esc(value)}</strong><small>${esc(small)}</small></article>`;
function renderEvents(events){$("event-list").innerHTML=events.length?events.slice().reverse().map(event=>`<li><time>${fmtTime(event.occurred_at_ms)}</time><span class="event-action">${esc(event.action)}</span><span>${event.exit_code==null?"容器事件":`退出码 ${event.exit_code}`}${event.oom_killed?" · OOM":""}</span></li>`).join(""):`<li class="empty">所选时间范围内暂无事件</li>`}

function disconnectLogs(){if(app.logController){app.logController.abort();app.logController=null}}
function hideLogs(){disconnectLogs();app.logVisible=false;$("log-output").classList.add("hidden");$("log-view-controls").classList.add("hidden");$("log-toggle").textContent="查看日志";$("log-toggle").setAttribute("aria-expanded","false");setLogStatus("","未打开")}
function toggleLogs(){if(app.logVisible){hideLogs();return}app.logVisible=true;$("log-output").classList.remove("hidden");$("log-view-controls").classList.remove("hidden");$("log-toggle").textContent="收起日志";$("log-toggle").setAttribute("aria-expanded","true");connectLogs(true)}
function setLogStatus(state,text){$("log-status-dot").className=`log-status-dot ${state}`;$("log-status").textContent=text}
function clearLogs(message="暂无日志输出"){$("log-output").innerHTML=`<div class="log-empty">${esc(message)}</div>`;app.logLines=0}
function appendLog(record){
  if(record.type==="error"){setLogStatus("error",record.message);notify(record.message);return false}
  const output=$("log-output"),empty=output.querySelector(".log-empty");if(empty)empty.remove();
  const line=document.createElement("div");line.className=`log-line ${record.stream||"console"}`;
  const time=document.createElement("time");time.textContent=record.timestamp?new Date(record.timestamp).toLocaleTimeString("zh-CN",{hour12:false,hour:"2-digit",minute:"2-digit",second:"2-digit",fractionalSecondDigits:3}):"—";
  const stream=document.createElement("span");stream.className="log-stream";stream.textContent=record.stream||"console";
  const message=document.createElement("span");message.className="log-message";message.textContent=record.message;
  line.append(time,stream,message);output.append(line);app.logLines++;
  while(app.logLines>5000&&output.firstElementChild){output.firstElementChild.remove();app.logLines--}
  if(app.logAutoScroll)output.scrollTop=output.scrollHeight;
  return true;
}
async function connectLogs(reset){
  disconnectLogs();if(reset)clearLogs("正在加载最近日志…");if(!app.detailId)return;
  const controller=new AbortController();app.logController=controller;setLogStatus("connecting","正在连接实时日志…");
  const tail=$("log-tail").value;
  try{
    const response=await fetch(`/api/v1/containers/${app.detailId}/logs?tail=${tail}&follow=true`,{headers:{Accept:"application/x-ndjson"},signal:controller.signal});
    if(!response.ok){const body=await response.json().catch(()=>({}));throw new Error(body.message||`日志请求失败 (${response.status})`)}
    if(!response.body)throw new Error("浏览器不支持流式日志");
    setLogStatus("connected","实时跟随中");const reader=response.body.getReader(),decoder=new TextDecoder();let buffer="",streamFailed=false;
    while(true){const {value,done}=await reader.read();buffer+=decoder.decode(value||new Uint8Array(),{stream:!done});let newline;
      while((newline=buffer.indexOf("\n"))>=0){const raw=buffer.slice(0,newline);buffer=buffer.slice(newline+1);if(raw.trim()&&!appendLog(JSON.parse(raw)))streamFailed=true}
      if(done)break;
    }
    if(buffer.trim()&&!appendLog(JSON.parse(buffer)))streamFailed=true;if(!controller.signal.aborted&&!streamFailed)setLogStatus("ended","日志流已结束");
  }catch(error){if(error.name!=="AbortError"){setLogStatus("error",error.message);clearLogs(error.message);notify(error.message)}}
  finally{if(app.logController===controller)app.logController=null}
}

function drawChart(canvas,points,series){
  const rect=canvas.getBoundingClientRect(),dpr=Math.min(devicePixelRatio||1,2),width=Math.max(300,rect.width),height=rect.height||260;canvas.width=width*dpr;canvas.height=height*dpr;const ctx=canvas.getContext("2d");ctx.scale(dpr,dpr);ctx.clearRect(0,0,width,height);
  const pad={left:12,right:12,top:22,bottom:25},plotW=width-pad.left-pad.right,plotH=height-pad.top-pad.bottom;const values=series.flatMap(line=>points.map(point=>point[line.key]).filter(value=>value!=null&&Number.isFinite(value)));const max=Math.max(...values,1)*1.08;
  ctx.strokeStyle="#252f42";ctx.lineWidth=1;ctx.fillStyle="#718096";ctx.font="11px system-ui";ctx.textAlign="right";
  for(let i=0;i<=4;i++){const y=pad.top+plotH*i/4;ctx.beginPath();ctx.moveTo(pad.left,y);ctx.lineTo(width-pad.right,y);ctx.stroke();ctx.fillText(series[0].format(max*(4-i)/4),width-pad.right,y-4)}
  if(points.length<2){ctx.fillStyle="#718096";ctx.textAlign="center";ctx.fillText("等待更多采样数据",width/2,height/2);return}
  series.forEach((line,index)=>{ctx.strokeStyle=line.color;ctx.lineWidth=2;ctx.beginPath();let started=false;points.forEach((point,i)=>{const value=point[line.key];if(value==null||!Number.isFinite(value)){started=false;return}const x=pad.left+plotW*i/(points.length-1),y=pad.top+plotH*(1-value/max);if(!started){ctx.moveTo(x,y);started=true}else ctx.lineTo(x,y)});ctx.stroke();ctx.fillStyle=line.color;ctx.textAlign="left";ctx.fillRect(pad.left+index*110,pad.top-14,8,3);ctx.fillText(line.name,pad.left+12+index*110,pad.top-9)});
  ctx.fillStyle="#718096";ctx.textAlign="left";ctx.fillText(new Date(points[0].sampled_at_ms).toLocaleTimeString("zh-CN",{hour:"2-digit",minute:"2-digit"}),pad.left,height-5);ctx.textAlign="right";ctx.fillText(new Date(points.at(-1).sampled_at_ms).toLocaleTimeString("zh-CN",{hour:"2-digit",minute:"2-digit"}),width-pad.right,height-5)
}

$("refresh-button").addEventListener("click",refreshDashboard);$("search-input").addEventListener("input",renderRows);$("back-button").addEventListener("click",()=>navigate("/"));window.addEventListener("popstate",route);document.querySelectorAll("[data-nav]").forEach(link=>link.addEventListener("click",event=>{event.preventDefault();navigate(link.pathname)}));
$("state-filter").addEventListener("change",event=>{app.stateFilter=event.currentTarget.value;renderRows()});
["cpu-card","memory-card","tcp-card"].forEach(id=>{$(id).addEventListener("click",()=>navigate("/system"));$(id).addEventListener("keydown",event=>{if(event.key==="Enter"||event.key===" "){event.preventDefault();navigate("/system")}})});
$("system-back-button").addEventListener("click",()=>navigate("/"));$("system-range-buttons").addEventListener("click",event=>{const button=event.target.closest("button[data-range]");if(!button)return;document.querySelectorAll("#system-range-buttons button").forEach(item=>item.classList.toggle("active",item===button));app.systemRange=Number(button.dataset.range);refreshSystemDashboard()});
document.querySelectorAll("[data-sort]").forEach(button=>button.addEventListener("click",()=>setSort(button.dataset.sort)));
$("range-buttons").addEventListener("click",event=>{const button=event.target.closest("button[data-range]");if(!button)return;document.querySelectorAll("#range-buttons button").forEach(item=>item.classList.toggle("active",item===button));app.range=Number(button.dataset.range);refreshDetail()});
$("log-toggle").addEventListener("click",toggleLogs);$("log-tail").addEventListener("change",()=>connectLogs(true));$("log-reconnect").addEventListener("click",()=>connectLogs(true));$("log-clear").addEventListener("click",()=>clearLogs());$("log-autoscroll").addEventListener("click",event=>{app.logAutoScroll=!app.logAutoScroll;event.currentTarget.classList.toggle("active",app.logAutoScroll);event.currentTarget.textContent=app.logAutoScroll?"自动滚动":"已暂停滚动";if(app.logAutoScroll){const output=$("log-output");output.scrollTop=output.scrollHeight}});
window.addEventListener("resize",()=>{if(app.detailId)refreshDetail()});
initAlerts();
route();
