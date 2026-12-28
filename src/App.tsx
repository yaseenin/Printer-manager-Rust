import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import ConsumableMachineCard from "./components/ConsumableMachineCard";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Section = "Overview" | "Printers" | "Analytics" | "Reports" | "Consumables" | "Settings";
type Toner = { level: number; status: string };
type Tray = { name: string; status: string; sheets: number };
type SnmpInfo = { ip: string; snmp_reachable: boolean; total_impressions?: number; serial_number?: string; toner: Record<string,Toner>; trays: Record<string,Tray>; alerts: {type:string;message:string}[]; errors: string[] };
type SnmpItem = { machine_id:number; name:string; info?:SnmpInfo; error?:string; last_checked_at:string };
type Printer = { id:number; name:string; ip:string; brand?:string; model?:string; icon?:string|null; online:boolean; today:number; yesterday:number; current_counter?:{timestamp:string;total_impressions:number}; serial?:string; last_online?:string; snmp?:SnmpInfo };
type Dashboard = { total_machines:number; online:number; offline:number; today_prints:number; last_sync:string };
type Daily = { range_days:number; data:{date:string;clicks:number}[] };
type DashboardRefreshData = { printers:Printer[]; daily:Daily };
type AnalyticsReport = {
 total:number; previous_total:number; business_hours_utilization:number; insights:string[];
 daily:{date:string;clicks:number}[];
 daily_details:{date:string;total:number;slots:number[]}[];
 intervals:{machine_id:number;machine_name:string;timestamp:string;date:string;slot:string;clicks:number}[];
 machine_breakdown:{machine_id:number;machine_name:string;ip:string;active:number;total:number;daily_average:number;slots:number[];top_slots:{time:string;clicks:number}[]}[];
 weekday_totals:{day:string;clicks:number}[];
 heatmap:{days:string[];slots:number[][]};
 peak_hour:{hour:number|null;clicks:number};
 quietest_hour:{hour:number|null;clicks:number};
 busiest_day:{day:string|null;clicks:number};
};

type LiveTodayDetail = {
 date:string; start_slot:number; end_slot:number; total:number;
 slots:{time:string;clicks:number}[];
 machines:{machine_id:number;machine_name:string;ip:string;active:number;total:number;slots:{time:string;clicks:number}[]}[];
};
type Report = { machine_id:number; machine_name:string; date:string; prints:number };
type Consumable = { machine_id:number; code:string; name:string; category:string; last_counter:number; note:string };
type ConsumableLog = { ts:string; machine_id:number; code:string; name:string; old_counter:number; new_counter:number; yield_used:number; note:string };
type DbStatus = {primary_exists:boolean;primary_path:string;consumables_exists:boolean;consumables_path:string};
type DbDiagnostics = {write_ok:boolean;readback_ok:boolean;test_id:number;checked_at:string;database_path:string;database_bytes:number;counter_rows:number;latest_counter_at?:string|null;analytics_rows:number;latest_analytics_at?:string|null;baseline_rows:number};
type Engine = {application:string;version:string;engine:string;monitoring_started:boolean;database_connected:boolean};
const sections:Section[]=["Overview","Printers","Analytics","Reports","Consumables","Settings"];
const n=(v?:number)=>v===undefined||v===null?"—":v.toLocaleString();
const today=()=>new Date().toISOString().slice(0,10);
const dateOffset=(days:number)=>{const d=new Date();d.setDate(d.getDate()-days);return [d.getFullYear(),String(d.getMonth()+1).padStart(2,"0"),String(d.getDate()).padStart(2,"0")].join("-")};
const withTodayTotal=(value:Daily,total:number):Daily=>{const date=dateOffset(0);return {...value,data:value.data.some(item=>item.date===date)?value.data.map(item=>item.date===date?{...item,clicks:total}:item):[...value.data,{date,clicks:total}].sort((a,b)=>a.date.localeCompare(b.date))};};
const dailyForRange=(value:Daily,days:number):Daily=>({...value,range_days:days,data:value.data.filter(item=>item.date>=dateOffset(days-1))});
const shiftDate=(value:string,days:number)=>{const [year,month,day]=value.split("-").map(Number);const d=new Date(year,month-1,day);d.setDate(d.getDate()+days);return [d.getFullYear(),String(d.getMonth()+1).padStart(2,"0"),String(d.getDate()).padStart(2,"0")].join("-")};
function csvDownload(filename:string, rows:string[][]) {
  const csv=rows.map(row=>row.map(value=>'"'+String(value??"").replaceAll('"','""')+'"').join(",")).join("\r\n");
  const blob=new Blob(["\uFEFF"+csv],{type:"text/csv;charset=utf-8"});
  const url=URL.createObjectURL(blob); const a=document.createElement("a"); a.href=url; a.download=filename; a.click(); URL.revokeObjectURL(url);
}
function BarChart({data}:{data:{date:string;clicks:number}[]}) {
  const max=Math.max(1,...data.map(x=>x.clicks));
  return <div className="bar-chart">{[...data].reverse().map(item=><div className="bar-column" key={item.date} title={item.date+": "+item.clicks.toLocaleString()}><strong>{item.clicks?item.clicks.toLocaleString():""}</strong><div className="bar-track"><i style={{height:(item.clicks/max*100)+"%"}}/></div><small>{item.date.slice(5)}</small></div>)}</div>;
}
function ReportLineChart({data}:{data:{month:string;prints:number}[]}) {
 const max=Math.max(1,...data.map(item=>item.prints));
 const points=data.map((item,index)=>({x:data.length<=1?500:30+(index/(data.length-1))*940,y:185-(item.prints/max)*155,item}));
 return <div className="report-line-chart"><svg viewBox="0 0 1000 220" preserveAspectRatio="none" role="img" aria-label="Monthly print volume line chart"><line x1="30" y1="185" x2="970" y2="185" className="report-chart-axis"/>{points.length>1&&<polyline points={points.map(point=>point.x+","+point.y).join(" ")} className="report-line-path"/>}{points.map(point=><circle key={point.item.month} cx={point.x} cy={point.y} r="5" className="report-line-point"><title>{point.item.month}: {point.item.prints.toLocaleString()} prints</title></circle>)}</svg><div className="report-line-labels">{data.map(item=><span key={item.month}>{item.month}</span>)}</div></div>;
}
function PrinterHistoryCharts({data}:{data:{date:string;clicks:number}[]}) {
 const max=Math.max(1,...data.map(item=>item.clicks));
 const points=data.map((item,index)=>{const x=data.length<=1?50:8+(index/(data.length-1))*84;const y=92-(item.clicks/max)*78;return x+","+y;}).join(" ");
 return <div className="printer-history-charts">{data.length?<><div className="history-line-chart"><svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label="Daily print activity line chart"><line x1="8" y1="92" x2="92" y2="92"/><polyline points={points}/></svg></div><div className="history-bar-chart">{data.map(item=><div className="history-bar-column" key={item.date} title={item.date+": "+item.clicks.toLocaleString()+" clicks"}><span style={{height:Math.max(2,item.clicks/max*100)+"%"}}/><small>{item.date.slice(5)}</small></div>)}</div><div className="history-chart-legend"><span>{data[0].date}</span><strong>{data.reduce((sum,item)=>sum+item.clicks,0).toLocaleString()} clicks</strong><span>{data[data.length-1].date}</span></div></>:<p className="muted-text">No print history available for this period.</p>}</div>;
}
function PrinterCard({printer,onOpen}:{printer:Printer;onOpen:(printer:Printer)=>void}) {
 const [expanded,setExpanded]=useState(false); const snmp=printer.snmp;
 const toner=Object.entries(snmp?.toner??{});
 const trays=Object.values(snmp?.trays??{});
 const alerts=[...(snmp?.alerts??[]).map(a=>a.message),...(snmp?.errors??[])];
 return <article className="printer-card clickable-printer-card" onClick={()=>onOpen(printer)} role="button" tabIndex={0} onKeyDown={e=>{if(e.key==="Enter"||e.key===" "){e.preventDefault();onOpen(printer);}}}>
  <div className="printer-card-header"><div className="printer-icon">{printer.icon?<img src={printer.icon} alt="" />:"▤"}</div><div className="printer-identity"><h3>{printer.name||"Unnamed printer"}</h3><p>{[printer.brand,printer.model].filter(Boolean).join(" ")||"Model not specified"}</p><p>IP: {printer.ip}</p><p>SN: {snmp?.serial_number||printer.serial||"Not available"}</p><span className={"printer-status "+(printer.online?"online":"offline")}>{printer.online?"Online":"Offline"}</span>{!printer.online&&printer.last_online&&<span className="last-seen">Last: {printer.last_online}</span>}</div><div className="day-counters"><strong>{n(printer.today)}</strong><span>Today</span><b>{n(printer.yesterday)}</b><span>Yesterday</span></div></div>
  <div className="printer-details"><div className="detail-row"><span>Total impressions</span><strong>{n(snmp?.total_impressions??printer.current_counter?.total_impressions)}</strong></div><div className="detail-row"><span>SNMP</span><strong>{snmp?.snmp_reachable?"Reachable":snmp?"Unavailable":"Waiting for poll"}</strong></div>
  <button className="text-button" onClick={e=>{e.stopPropagation();setExpanded(!expanded);}}>{expanded?"Hide details":"Show toner, trays & alerts"}</button>
  {expanded&&<><div className="detail-section"><h4>Alerts</h4>{alerts.length?alerts.map((a,i)=><p className="alert-line" key={i}>⚠ {a}</p>):<p className="muted-line">No reported errors</p>}</div><div className="detail-section"><h4>Toner</h4>{toner.length?<div className="toner-list">{toner.map(([color,item])=><span className={"toner-chip toner-"+item.status} key={color}>{color}: {item.level}%</span>)}</div>:<p className="muted-line">No toner data reported</p>}</div><div className="detail-section"><h4>Paper trays</h4>{trays.length?trays.map(t=><p className="tray-line" key={t.name}>{t.name}: {t.status==="ok"?t.sheets+" sheets":t.status}</p>):<p className="muted-line">No tray data reported</p>}</div></>}
  </div>
 </article>;
}
export default function App() {
 const [section,setSection]=useState<Section>("Overview");
 const [selectedPrinter,setSelectedPrinter]=useState<Printer|null>(null);
 const [editPrinter,setEditPrinter]=useState<{id:number;name:string;brand:string;model:string;ip:string}|null>(null);
 const [printerHistory,setPrinterHistory]=useState<Daily|null>(null);
 const [historyDays,setHistoryDays]=useState(30);
 const [historyBusy,setHistoryBusy]=useState(false);
 const [printerSearch,setPrinterSearch]=useState("");
 const [printerSort,setPrinterSort]=useState("name-asc");
 const [machineRefreshMode,setMachineRefreshMode]=useState((["off","30","60","120"].includes(localStorage.getItem("pm.machineRefreshMode")||"off")?localStorage.getItem("pm.machineRefreshMode"):"off")||"off");
 const [paperAlertMessages,setPaperAlertMessages]=useState<string[]>([]);
 const [detailBusy,setDetailBusy]=useState(false);
 const [paperAlertSettings,setPaperAlertSettings]=useState<{enabled:boolean;printers:Record<string,{enabled:boolean;trays:Record<string,boolean>}>}>(()=>{try{return JSON.parse(localStorage.getItem("pm.paperAlerts")||"null")??{enabled:true,printers:{}};}catch{return {enabled:true,printers:{}};}});
 const previousTrayStates=useRef<Record<string,string>>({});
 const [dashboard,setDashboard]=useState<Dashboard|null>(null);
 const [printers,setPrinters]=useState<Printer[]>([]);
 const [daily,setDaily]=useState<Daily|null>(null);
 const [heatmap,setHeatmap]=useState<{days:string[];slots:number[][]}|null>(null);
 const [live,setLive]=useState<Record<string,number>>({});
 const [peak,setPeak]=useState<{hour:number|null;clicks:number}|null>(null);
 const [reports,setReports]=useState<Report[]>([]);
 const [consumables,setConsumables]=useState<Consumable[]>([]);
 const [logs,setLogs]=useState<ConsumableLog[]>([]);
 const [db,setDb]=useState<DbStatus|null>(null);
 const [dbDiagnostics,setDbDiagnostics]=useState<DbDiagnostics|null>(null);
 const [dbTestBusy,setDbTestBusy]=useState(false);
 const [dbTestError,setDbTestError]=useState("");
 const [backupStatus,setBackupStatus]=useState<{success?:boolean;last_backup_at?:string;backup_directory?:string;primary_bytes?:number;consumables_bytes?:number;retained_backups?:number;last_error?:string}|null>(null);
 const [backupBusy,setBackupBusy]=useState(false);
 const [backupSets,setBackupSets]=useState<{id:string;created_at:string;primary_bytes:number;consumables_bytes:number}[]>([]);
 const [restoreBackupId,setRestoreBackupId]=useState("");
 const [restoreBusy,setRestoreBusy]=useState(false);
 const [restoreMessage,setRestoreMessage]=useState("");
 const [engine,setEngine]=useState<Engine|null>(null);
 const [snmpState,setSnmpState]=useState<{running:boolean;interval_seconds:number;counter_updated?:boolean;printer_count:number;last_cycle_at?:string;updated_at?:string;last_error?:string;printers:SnmpItem[]}|null>(null);
 const [busy,setBusy]=useState(false); const [error,setError]=useState("");
 const [monitoringPaused,setMonitoringPaused]=useState(false); const [pauseBusy,setPauseBusy]=useState(false);
 const [documentVisible,setDocumentVisible]=useState(()=>!document.hidden);
 useEffect(()=>{const updateVisibility=()=>setDocumentVisible(!document.hidden);document.addEventListener("visibilitychange",updateVisibility);return()=>document.removeEventListener("visibilitychange",updateVisibility);},[]);
 const [range,setRange]=useState(7); const [snmpRefreshSeconds,setSnmpRefreshSeconds]=useState(([5,15,30,60,120,300,600,900].includes(Number(localStorage.getItem("pm.snmpRefreshSeconds"))) ? Number(localStorage.getItem("pm.snmpRefreshSeconds")) : 60));
 const [tonerRefreshSeconds,setTonerRefreshSeconds]=useState(([5,15,30,60,120,300,600,900].includes(Number(localStorage.getItem("pm.tonerRefreshSeconds"))) ? Number(localStorage.getItem("pm.tonerRefreshSeconds")) : 60));
 const [trayRefreshSeconds,setTrayRefreshSeconds]=useState(([5,15,30,60,120,300,600,900].includes(Number(localStorage.getItem("pm.trayRefreshSeconds"))) ? Number(localStorage.getItem("pm.trayRefreshSeconds")) : 60));
 const [errorRefreshSeconds,setErrorRefreshSeconds]=useState(([5,15,30,60,120,300,600,900].includes(Number(localStorage.getItem("pm.errorRefreshSeconds"))) ? Number(localStorage.getItem("pm.errorRefreshSeconds")) : 60));
 const [analyticsFrom,setAnalyticsFrom]=useState(()=>dateOffset(6)); const [analyticsTo,setAnalyticsTo]=useState(()=>dateOffset(0));
 const [analyticsAppliedFrom,setAnalyticsAppliedFrom]=useState(()=>dateOffset(6)); const [analyticsAppliedTo,setAnalyticsAppliedTo]=useState(()=>dateOffset(0));
 const [analyticsMachine,setAnalyticsMachine]=useState("all"); const [analyticsReport,setAnalyticsReport]=useState<AnalyticsReport|null>(null); const [analyticsLoading,setAnalyticsLoading]=useState(false);
 const [liveTodayDetail,setLiveTodayDetail]=useState<LiveTodayDetail|null>(null); const [liveTodayMachine,setLiveTodayMachine]=useState("all"); const [liveTodayLoading,setLiveTodayLoading]=useState(false);
 const dashboardDays=useMemo(()=>new Date().getDay()===1?14:7,[]);
 const [dashboardDaily,setDashboardDaily]=useState<Daily|null>(null);
 const [dashboardFilter,setDashboardFilter]=useState<"All"|"Online"|"Offline">("All");
 const [dashboardSort,setDashboardSort]=useState("clicks-desc");
 const [showAddPrinter,setShowAddPrinter]=useState(false);
 const [newPrinter,setNewPrinter]=useState({name:"",brand:"",model:"",ip:"",isColor:"1"});
 const [pendingPrinterIcon,setPendingPrinterIcon]=useState<File|null>(null);
 const [printerIconPreview,setPrinterIconPreview]=useState("");
 const [iconTarget,setIconTarget]=useState<"new"|number>("new");
 const printerIconInput=useRef<HTMLInputElement>(null);
 const [theme,setTheme]=useState(localStorage.getItem("pm.theme")||"dark");
 const [reportMachine,setReportMachine]=useState("all"); const [reportFrom,setReportFrom]=useState(""); const [reportTo,setReportTo]=useState(today());
 const [reportView,setReportView]=useState<"line"|"bar"|"table">("bar");
 const [reportLoading,setReportLoading]=useState(false);
 const [reportLoadedAt,setReportLoadedAt]=useState("");
 const [consumableMachine,setConsumableMachine]=useState("all"); const [category,setCategory]=useState("all"); const [consumableView,setConsumableView]=useState<"inventory"|"yield"|"logs">("inventory");
 const [consumableLayout,setConsumableLayout]=useState<"cards"|"table">("cards");
 const [consumableActionBusy,setConsumableActionBusy]=useState<string|null>(null);
 const refreshInProgress=useRef(false);
 const dashboardCounterBaseline=useRef<Record<number,number>>({});
 const dashboardRefreshRequest=useRef<{days:number;promise:Promise<DashboardRefreshData>}|null>(null);
 const loadDashboardRefreshData=useCallback(async(days:number):Promise<DashboardRefreshData>=>{
  let activeRequest=dashboardRefreshRequest.current;
  while(activeRequest){
   const data=await activeRequest.promise;
   if(activeRequest.days>=days)return {...data,daily:dailyForRange(data.daily,days)};
   activeRequest=dashboardRefreshRequest.current;
  }
  let request:Promise<DashboardRefreshData>;
  request=invoke<DashboardRefreshData>("get_dashboard_refresh_data",{days}).finally(()=>{
   if(dashboardRefreshRequest.current?.promise===request)dashboardRefreshRequest.current=null;
  });
  dashboardRefreshRequest.current={days,promise:request};
  return request;
 },[]);
 const refresh=useCallback(async()=>{
  if(refreshInProgress.current)return;
  refreshInProgress.current=true;
  setBusy(true); setError("");
  try{
   const tasks=await Promise.allSettled([
    loadDashboardRefreshData(Math.max(range,dashboardDays)),
    invoke<{days:string[];slots:number[][]}>("get_analytics_heatmap",{days:range}),invoke<Record<string,number>>("get_analytics_live"),
    invoke<{hour:number|null;clicks:number}>("get_analytics_peak"),
    invoke<Consumable[]>("get_consumables_data"),invoke<ConsumableLog[]>("get_consumable_logs"),
    invoke<DbStatus>("get_database_paths"),invoke<Engine>("get_engine_status"),
    invoke<{running:boolean;interval_seconds:number;counter_updated?:boolean;printer_count:number;last_cycle_at?:string;updated_at?:string;last_error?:string;printers:SnmpItem[]}>("get_snmp_monitoring_status")
   ]);
   const [refreshData,h,lv,pk,cs,lg,ds,en,sm]=tasks;
   const failures:string[]=[];
   if(refreshData.status==="fulfilled"){
    const {printers,daily:dailyData}=refreshData.value;
    const todayPrints=printers.reduce((total,printer)=>total+printer.today,0);
    setPrinters(printers);
    for(const printer of printers){if(printer.current_counter)dashboardCounterBaseline.current[printer.id]=printer.current_counter.total_impressions;}
    setDaily(dailyForRange(dailyData,range));
    setDashboardDaily(withTodayTotal(dailyForRange(dailyData,dashboardDays),todayPrints));
    const online=printers.filter(printer=>printer.online).length;
    setDashboard({total_machines:printers.length,online,offline:printers.length-online,today_prints:todayPrints,last_sync:new Date().toLocaleString()});
   } else failures.push(String(refreshData.reason));
   if(h.status==="fulfilled") setHeatmap(h.value); else failures.push(String(h.reason));
   if(lv.status==="fulfilled") setLive(lv.value); else failures.push(String(lv.reason));
   if(pk.status==="fulfilled") setPeak(pk.value); else failures.push(String(pk.reason));
   if(cs.status==="fulfilled") setConsumables(cs.value); else failures.push(String(cs.reason));
   if(lg.status==="fulfilled") setLogs(lg.value); else failures.push(String(lg.reason));
   if(ds.status==="fulfilled") setDb(ds.value); else failures.push(String(ds.reason));
   if(en.status==="fulfilled") setEngine(en.value); else failures.push(String(en.reason));
   if(sm.status==="fulfilled") setSnmpState(sm.value); else failures.push(String(sm.reason));
   if(failures.length) setError(failures.join(" · "));
  }finally{
   refreshInProgress.current=false;
   setBusy(false);
  }
 },[range,dashboardDays,loadDashboardRefreshData]);
 useEffect(()=>{if(!monitoringPaused)void refresh();},[refresh,monitoringPaused]);
 useEffect(()=>{let unlisten:(()=>void)|undefined;void listen("tray-refresh",()=>{void refresh();}).then(fn=>{unlisten=fn;});return()=>{unlisten?.();};},[refresh]);
 useEffect(()=>{if(section!=="Settings"||monitoringPaused||!documentVisible)return;let cancelled=false;let loading=false;const loadBackupData=async()=>{if(loading)return;loading=true;try{const [status,result]=await Promise.all([invoke<NonNullable<typeof backupStatus>>("get_database_backup_status"),invoke<{backups:{id:string;created_at:string;primary_bytes:number;consumables_bytes:number}[]}>("get_database_backups")]);if(!cancelled){setBackupStatus(status);setBackupSets(result.backups);setRestoreBackupId(current=>current||result.backups[0]?.id||"");}}catch(e){if(!cancelled)setError(String(e));}finally{loading=false;}};void loadBackupData();const timer=window.setInterval(()=>void loadBackupData(),30000);return()=>{cancelled=true;window.clearInterval(timer);};},[section,monitoringPaused,documentVisible]);
 useEffect(()=>{
  if(section!=="Analytics"||monitoringPaused||!documentVisible)return;
  let cancelled=false;
  let loading=false;
  const load=async()=>{
   if(loading)return;
   loading=true;
   setAnalyticsLoading(true);
   try{
    const result=await invoke<AnalyticsReport>("get_analytics_report",{startDate:analyticsAppliedFrom,endDate:analyticsAppliedTo,machineId:analyticsMachine==="all"?null:Number(analyticsMachine)});
    if(!cancelled)setAnalyticsReport(result);
   }catch(e){if(!cancelled)setError(String(e));}
   finally{loading=false;if(!cancelled)setAnalyticsLoading(false);}
  };
  void load();
  const timer=window.setInterval(()=>void load(),60000);
  return()=>{cancelled=true;window.clearInterval(timer);};
 },[section,analyticsAppliedFrom,analyticsAppliedTo,analyticsMachine,monitoringPaused,documentVisible]);
 useEffect(()=>{
  if(section!=="Analytics"||monitoringPaused||!documentVisible)return;
  let cancelled=false;
  let loading=false;
  const loadLiveToday=async()=>{
   if(loading)return;
   loading=true;
   setLiveTodayLoading(true);
   try{const result=await invoke<LiveTodayDetail>("get_analytics_live_detail");if(!cancelled)setLiveTodayDetail(result);}
   catch(e){if(!cancelled)setError(String(e));}
   finally{loading=false;if(!cancelled)setLiveTodayLoading(false);}
  };
  void loadLiveToday();
  const timer=window.setInterval(()=>void loadLiveToday(),30000);
  return()=>{cancelled=true;window.clearInterval(timer);};
 },[section,monitoringPaused,documentVisible]);
 useEffect(()=>{
  if(section!=="Reports"||monitoringPaused)return;
  try{
   const cached=localStorage.getItem("pm.reports.cache");
   if(cached){const parsed=JSON.parse(cached) as {rows:Report[];loadedAt:string};if(Array.isArray(parsed.rows)){setReports(parsed.rows);setReportLoadedAt(parsed.loadedAt||"Cached data");}}
  }catch{}
  void loadReports();
 },[section,monitoringPaused]);
 useEffect(()=>{void invoke("set_snmp_refresh_intervals",{counterSeconds:snmpRefreshSeconds,tonerSeconds:tonerRefreshSeconds,traySeconds:trayRefreshSeconds,errorSeconds:errorRefreshSeconds}).then(()=>setSnmpState(current=>current?{...current,interval_seconds:snmpRefreshSeconds}:current)).catch(e=>setError(String(e)));localStorage.setItem("pm.snmpRefreshSeconds",String(snmpRefreshSeconds));localStorage.setItem("pm.tonerRefreshSeconds",String(tonerRefreshSeconds));localStorage.setItem("pm.trayRefreshSeconds",String(trayRefreshSeconds));localStorage.setItem("pm.errorRefreshSeconds",String(errorRefreshSeconds));},[snmpRefreshSeconds,tonerRefreshSeconds,trayRefreshSeconds,errorRefreshSeconds]);
 useEffect(()=>{
  if(monitoringPaused)return;
  let active=true;
  let dashboardRefreshInProgress=false;
  let lastDashboardRefresh=0;
  let unlisten:(()=>void)|undefined;
  void listen<{running:boolean;interval_seconds:number;counter_updated?:boolean;printer_count:number;last_cycle_at?:string;updated_at?:string;last_error?:string;printers:SnmpItem[]}>("snmp-cycle-complete",async(event)=>{
   if(!active)return;
   setSnmpState(event.payload);
   if(!event.payload.counter_updated)return;
   const todayDate=dateOffset(0);
   let todayDelta=0;
   for(const item of event.payload.printers){
    const counter=item.info?.total_impressions;
    if(counter===undefined||counter===null)continue;
    const previous=dashboardCounterBaseline.current[item.machine_id];
    dashboardCounterBaseline.current[item.machine_id]=counter;
    if(previous!==undefined&&counter>previous)todayDelta+=counter-previous;
   }
   if(todayDelta>0){
    setDashboardDaily(current=>{
     if(!current)return current;
     const existing=current.data.find(item=>item.date===todayDate);
     if(existing)return {...current,data:current.data.map(item=>item.date===todayDate?{...item,clicks:item.clicks+todayDelta}:item)};
     return {...current,data:[...current.data,{date:todayDate,clicks:todayDelta}].sort((a,b)=>a.date.localeCompare(b.date))};
    });
    setDashboard(current=>current?{...current,today_prints:current.today_prints+todayDelta}:current);
   }
   const now=Date.now();
   if(dashboardRefreshInProgress||now-lastDashboardRefresh<10000)return;
   dashboardRefreshInProgress=true;
   lastDashboardRefresh=now;
   try{
    const refreshData=await loadDashboardRefreshData(dashboardDays);
    const updatedPrinters=refreshData.printers;
    if(!active)return;
    const online=updatedPrinters.filter(printer=>printer.online).length;
    const todayPrints=updatedPrinters.reduce((total,printer)=>total+printer.today,0);
    setDashboard({total_machines:updatedPrinters.length,online,offline:updatedPrinters.length-online,today_prints:todayPrints,last_sync:new Date().toLocaleString()});
    setDashboardDaily(withTodayTotal(dailyForRange(refreshData.daily,dashboardDays),todayPrints));
    setPrinters(updatedPrinters);
   }catch(e){if(active)setError(String(e));}
   finally{dashboardRefreshInProgress=false;}
  }).then(fn=>{if(active)unlisten=fn;else fn();});
  return()=>{active=false;unlisten?.();};
 },[monitoringPaused,dashboardDays,loadDashboardRefreshData]);
 useEffect(()=>{document.documentElement.dataset.theme=theme;localStorage.setItem("pm.theme",theme);},[theme]);
 useEffect(()=>{localStorage.setItem("pm.paperAlerts",JSON.stringify(paperAlertSettings));},[paperAlertSettings]);
 useEffect(()=>{void invoke("save_app_settings",{settings:{"pm.machineRefreshMode":machineRefreshMode,"pm.paperAlerts":JSON.stringify(paperAlertSettings),"pm.snmpRefreshSeconds":String(snmpRefreshSeconds),"pm.tonerRefreshSeconds":String(tonerRefreshSeconds),"pm.trayRefreshSeconds":String(trayRefreshSeconds),"pm.errorRefreshSeconds":String(errorRefreshSeconds),"pm.theme":theme}}).catch(e=>setError(String(e)));},[machineRefreshMode,paperAlertSettings,snmpRefreshSeconds,tonerRefreshSeconds,trayRefreshSeconds,errorRefreshSeconds,theme]);
 useEffect(()=>{if(!snmpState)return;for(const item of snmpState.printers){for(const [key,tray] of Object.entries(item.info?.trays??{})){const id=item.machine_id+":"+key;const current=tray.status;const previous=previousTrayStates.current[id];const message=item.name+" · "+tray.name+" is empty";const printerSetting=paperAlertSettings.printers[String(item.machine_id)];const enabled=printerSetting?.enabled!==false&&printerSetting?.trays?.[key]!==false;if(current==="ok"){setPaperAlertMessages(alerts=>alerts.filter(alert=>alert!==message));}else if(paperAlertSettings.enabled&&enabled&&current==="empty"&&previous!=="empty"){setPaperAlertMessages(alerts=>[message,...alerts].slice(0,12));if("Notification" in window&&Notification.permission==="granted")new Notification("Printer paper alert",{body:message});}previousTrayStates.current[id]=current;}}},[snmpState,paperAlertSettings]);
 const snmpById=useMemo(()=>new Map((snmpState?.printers??[]).map(p=>[p.machine_id,p.info] as const)),[snmpState]);
 const fleet=useMemo(()=>printers.map(p=>({...p,snmp:snmpById.get(p.id)})),[printers,snmpById]);
 const filteredPrinterFleet=useMemo(()=>{const query=printerSearch.trim().toLowerCase();const items=(query?fleet.filter(p=>[p.name,p.brand,p.model,p.ip,p.serial,p.snmp?.serial_number].some(value=>(value??"").toLowerCase().includes(query))):fleet.slice());items.sort((a,b)=>{if(printerSort==="name-desc")return b.name.localeCompare(a.name);if(printerSort==="online-first")return Number(b.online)-Number(a.online)||a.name.localeCompare(b.name);if(printerSort==="offline-first")return Number(a.online)-Number(b.online)||a.name.localeCompare(b.name);if(printerSort==="clicks-desc")return b.today-a.today;if(printerSort==="clicks-asc")return a.today-b.today;if(printerSort==="total-desc")return (b.current_counter?.total_impressions??0)-(a.current_counter?.total_impressions??0);if(printerSort==="total-asc")return (a.current_counter?.total_impressions??0)-(b.current_counter?.total_impressions??0);return a.name.localeCompare(b.name);});return items;},[fleet,printerSearch,printerSort]);
 const dashboardFleet=useMemo(()=>{
  const items=fleet.filter(p=>dashboardFilter==="All"||(dashboardFilter==="Online"?p.online:!p.online));
  items.sort((a,b)=>{
   if(dashboardSort==="online-first") return Number(b.online)-Number(a.online)||a.name.localeCompare(b.name);
   if(dashboardSort==="offline-first") return Number(a.online)-Number(b.online)||a.name.localeCompare(b.name);
   if(dashboardSort==="name-asc") return a.name.localeCompare(b.name);
   if(dashboardSort==="name-desc") return b.name.localeCompare(a.name);
   if(dashboardSort==="clicks-asc") return a.today-b.today;
   return b.today-a.today;
  });
  return items;
 },[fleet,dashboardFilter,dashboardSort]);
 const filteredReports=useMemo(()=>reports.filter(r=>(reportMachine==="all"||String(r.machine_id)===reportMachine)&&(!reportFrom||r.date>=reportFrom)&&(!reportTo||r.date<=reportTo)),[reports,reportMachine,reportFrom,reportTo]);
 const monthlyReports=useMemo(()=>{const grouped=new Map<string,number>();for(const row of filteredReports){const month=row.date.slice(0,7);grouped.set(month,(grouped.get(month)??0)+row.prints);}return Array.from(grouped,([month,prints])=>({month,prints})).sort((a,b)=>a.month.localeCompare(b.month));},[filteredReports]);
 const printerReportTotals=useMemo(()=>{const grouped=new Map<number,{machine_id:number;machine_name:string;prints:number}>();for(const row of filteredReports){const item=grouped.get(row.machine_id)??{machine_id:row.machine_id,machine_name:row.machine_name,prints:0};item.prints+=row.prints;grouped.set(row.machine_id,item);}return Array.from(grouped.values()).sort((a,b)=>b.prints-a.prints);},[filteredReports]);
 const machineName=(id:number)=>printers.find(p=>p.id===id)?.name||"Machine "+id;
 const filteredConsumables=useMemo(()=>consumables.filter(c=>(consumableMachine==="all"||String(c.machine_id)===consumableMachine)&&(category==="all"||c.category===category)),[consumables,consumableMachine,category]);
 const yieldSummary=useMemo(()=>{const grouped=new Map<string,{yield_used:number;replacements:number}>();for(const log of logs){const key=log.machine_id+"-"+log.code;const item=grouped.get(key)??{yield_used:0,replacements:0};item.yield_used+=Math.max(0,log.yield_used??0);if(!String(log.note??"").startsWith("Serviced"))item.replacements+=1;grouped.set(key,item);}return consumables.map(c=>{const history=grouped.get(c.machine_id+"-"+c.code)??{yield_used:0,replacements:0};const currentCounter=printers.find(p=>p.id===c.machine_id)?.current_counter?.total_impressions??0;const used=Math.max(0,currentCounter-c.last_counter);return {machine_id:c.machine_id,code:c.code,name:c.name,category:c.category,yield_used:history.yield_used,replacements:history.replacements,latest_counter:c.last_counter,current_used:used,percent_used:c.last_counter>0?(used/Math.max(1,c.last_counter))*100:null};});},[logs,consumables,printers]);
 async function scheduleDatabaseRestore(){
  if(!restoreBackupId)return;
  const selected=backupSets.find(item=>item.id===restoreBackupId);
  if(!selected)return;
  const confirmed=window.confirm("Schedule restoration of both databases from "+selected.id+"? The current databases will be preserved as rollback files. The app must be fully closed and reopened to apply the restore. Any changes made after this backup will be replaced.");
  if(!confirmed)return;
  setRestoreBusy(true);setRestoreMessage("");
  try{
   await invoke("schedule_database_restore",{backupId:restoreBackupId});
   setRestoreMessage("Restore scheduled. Close Printer Manager completely, including its system-tray process, then reopen it to apply the selected backup.");
  }catch(e){setRestoreMessage("Could not schedule restore: "+String(e));}
  finally{setRestoreBusy(false);}
 }
 async function runDatabaseBackup(){
  setBackupBusy(true);
  try{
   const result=await invoke<NonNullable<typeof backupStatus>>("create_database_backup");
   setBackupStatus(result);
   const backups=await invoke<{backups:{id:string;created_at:string;primary_bytes:number;consumables_bytes:number}[]}>("get_database_backups");
   setBackupSets(backups.backups);
   setRestoreBackupId(current=>current||backups.backups[0]?.id||"");
  }catch(e){
   setBackupStatus(current=>({...current,success:false,last_error:String(e)}));
  }finally{
   setBackupBusy(false);
  }
 }
 async function runDatabaseWriteTest(){
  setDbTestBusy(true); setDbTestError("");
  try{
   const result=await invoke<DbDiagnostics>("run_database_write_test");
   setDbDiagnostics(result);
  }catch(e){setDbTestError(String(e));setDbDiagnostics(null);}
  finally{setDbTestBusy(false);}
 }
 async function addPrinter(event:FormEvent<HTMLFormElement>){
  event.preventDefault();
  try{
   const id=await invoke<number>("add_printer",{name:newPrinter.name.trim(),ip:newPrinter.ip.trim(),brand:newPrinter.brand.trim(),model:newPrinter.model.trim(),isColor:Number(newPrinter.isColor)});
   if(pendingPrinterIcon){await savePrinterIcon(id,pendingPrinterIcon);}
   setShowAddPrinter(false);
   setNewPrinter({name:"",brand:"",model:"",ip:"",isColor:"1"});
   setPendingPrinterIcon(null);setPrinterIconPreview("");
   await refresh();
   alert("Printer added successfully. ID: "+id);
  }catch(e){setError(String(e));}
 }
 async function savePrinterIcon(machineId:number,file:File){
  if(file.size>2*1024*1024){setError("Printer icon must be 2 MB or smaller.");return;}
  const mime=file.type.toLowerCase();
  if(!["image/png","image/jpeg","image/webp"].includes(mime)){setError("Choose a PNG, JPG or WebP image.");return;}
  const dataUrl=await new Promise<string>((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>typeof reader.result==="string"?resolve(reader.result):reject(new Error("Could not read selected image"));reader.onerror=()=>reject(new Error("Could not read selected image"));reader.readAsDataURL(file);});
  await invoke("save_printer_icon",{machineId,dataUrl});
  await refresh();
  setPrinters(current=>current.map(printer=>printer.id===machineId?{...printer,icon:dataUrl}:printer));
  setSelectedPrinter(current=>current?.id===machineId?{...current,icon:dataUrl}:current);
 }
 function handlePrinterIconSelection(file:File|null){
  if(!file)return;
  if(iconTarget==="new"){
   if(file.size>2*1024*1024){setError("Printer icon must be 2 MB or smaller.");return;}
   if(!["image/png","image/jpeg","image/webp"].includes(file.type.toLowerCase())){setError("Choose a PNG, JPG or WebP image.");return;}
   setPendingPrinterIcon(file);
   const reader=new FileReader();reader.onload=()=>setPrinterIconPreview(typeof reader.result==="string"?reader.result:"");reader.readAsDataURL(file);
  }else{
   void savePrinterIcon(iconTarget,file).catch(error=>setError(String(error)));
  }
 }
 async function reloadConsumables(){const [items,history]=await Promise.all([invoke<Consumable[]>("get_consumables_data"),invoke<ConsumableLog[]>("get_consumable_logs")]);setConsumables(items);setLogs(history);}
 async function seedConsumables(){const selected=printers.filter(p=>consumableMachine==="all"||String(p.id)===consumableMachine);if(!selected.length){alert("No printer selected.");return;}try{let count=0;for(const p of selected){count+=await invoke<number>("seed_machine_consumables",{machineId:p.id,currentCounter:p.current_counter?.total_impressions??0});}await reloadConsumables();alert("Added "+count+" missing consumable records.");}catch(e){setError(String(e));}}
 async function editNote(item:Consumable){const note=window.prompt("Consumable note",item.note||"");if(note===null)return;try{await invoke("update_consumable_note",{machineId:item.machine_id,code:item.code,note});await reloadConsumables();}catch(e){setError(String(e));}}
 async function resetItem(item:Consumable){const raw=window.prompt("Enter the new counter reading for "+item.name,item.last_counter.toString());if(raw===null)return;const value=Number(raw);if(!Number.isSafeInteger(value)||value<0){alert("Enter a valid non-negative whole number.");return;}const note=window.prompt("Reset note (optional)","")??"";try{await invoke("reset_consumable",{machineId:item.machine_id,code:item.code,newCounter:value,note});await reloadConsumables();}catch(e){setError(String(e));}}
 async function recordConsumableAction(item:Consumable,action:"Replaced"|"Serviced"){
  const currentCounter=printers.find(p=>p.id===item.machine_id)?.current_counter?.total_impressions;
  const key=item.machine_id+"-"+item.code;
  if(consumableActionBusy)return;
  if(!window.confirm("Mark "+item.name+" as "+action.toLowerCase()+"?\n\nThe app will use the latest saved counter for "+machineName(item.machine_id)+(currentCounter===undefined?"":": "+n(currentCounter))+". This will update its baseline and add a history entry."))return;
  const note=window.prompt(action+" note (optional)","");if(note===null)return;
  setConsumableActionBusy(key);
  try{
   const counter=await invoke<number>("record_consumable_action",{machineId:item.machine_id,code:item.code,action,note});
   await reloadConsumables();
   alert(item.name+" marked as "+action.toLowerCase()+" at counter "+n(counter)+".");
  }catch(e){setError(String(e));}
  finally{setConsumableActionBusy(null);}
 }
 async function loadReports(){
  setReportLoading(true);
  try{
   const rows=await invoke<Report[]>("get_reports_data");
   const loadedAt=new Date().toLocaleString();
   setReports(rows);setReportLoadedAt(loadedAt);
   localStorage.setItem("pm.reports.cache",JSON.stringify({rows,loadedAt}));
  }catch(e){setError(String(e));}
  finally{setReportLoading(false);}
 }
 function reportRangeShift(direction:number){
  const from=reportFrom||dateOffset(364),to=reportTo||today();
  const span=Math.max(1,Math.round((new Date(to+"T00:00:00").getTime()-new Date(from+"T00:00:00").getTime())/86400000)+1);
  return {from:shiftDate(from,direction*span),to:shiftDate(to,direction*span)};
 }
 function canShiftReportRange(direction:number){
  const target=reportRangeShift(direction);
  const oldest=reports.reduce((value,row)=>row.date<value?row.date:value,today());
  return direction>0?target.to<=today():target.to>=oldest;
 }
 function shiftReportRange(direction:number){
  const target=reportRangeShift(direction);
  if(!canShiftReportRange(direction))return;
  setReportFrom(target.from);setReportTo(target.to);
 }
 function exportReports(){csvDownload("printer-reports-filtered-"+today()+".csv",[["Machine","Machine ID","Date","Prints"],...filteredReports.map(r=>[r.machine_name,r.machine_id.toString(),r.date,r.prints.toString()])]);}
 function exportAllReports(){if(!reports.length){setError("No report rows are available to export.");return;}csvDownload("printer-reports-all-"+today()+".csv",[["Machine","Machine ID","Date","Prints"],...reports.map(r=>[r.machine_name,r.machine_id.toString(),r.date,r.prints.toString()])]);}
 function setReportPreset(days:number){setReportFrom(dateOffset(days-1));setReportTo(today());}
 function exportReportsExcel(allRows=false){
  const exportRows=allRows?reports:filteredReports;
  const exportMonthly=allRows?Array.from(reports.reduce((grouped,row)=>{const month=row.date.slice(0,7);grouped.set(month,(grouped.get(month)??0)+row.prints);return grouped;},new Map<string,number>()),([month,prints])=>({month,prints})).sort((a,b)=>a.month.localeCompare(b.month)):monthlyReports;
  const exportPrinters=allRows?Array.from(reports.reduce((grouped,row)=>{const item=grouped.get(row.machine_id)??{machine_id:row.machine_id,machine_name:row.machine_name,prints:0};item.prints+=row.prints;grouped.set(row.machine_id,item);return grouped;},new Map<number,{machine_id:number;machine_name:string;prints:number}>()).values()).sort((a,b)=>b.prints-a.prints):printerReportTotals;
  if(!exportRows.length){setError("No report rows are available for the selected export.");return;}
  const xmlEscape=(value:unknown)=>String(value??"").replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;").replaceAll("'","&apos;");
  const sheetName=(value:string)=>value.split("").filter(character=>!["\\","/","?","*",":","[","]"].includes(character)).join("").trim().slice(0,31)||"Printer";
  const used=new Set<string>();
  const makeSheet=(name:string,rows:unknown[][])=>{let safe=sheetName(name);let base=safe;let suffix=2;while(used.has(safe)){safe=(base.slice(0,27)+" "+suffix++).slice(0,31);}used.add(safe);const body=rows.map(row=>"<Row>"+row.map(value=>{const numeric=typeof value==="number"&&Number.isFinite(value);return "<Cell><Data ss:Type=\""+(numeric?"Number":"String")+"\">"+xmlEscape(value)+"</Data></Cell>";}).join("")+"</Row>").join("");return "<Worksheet ss:Name=\""+xmlEscape(safe)+"\"><Table>"+body+"</Table></Worksheet>";};
  const sheets:string[]=[];
  sheets.push(makeSheet("Combined", [["Date","Printer","Machine ID","Prints"],...exportRows.slice().sort((a,b)=>a.date.localeCompare(b.date)||a.machine_name.localeCompare(b.machine_name)).map(row=>[row.date,row.machine_name,row.machine_id,row.prints])]));
  sheets.push(makeSheet("Monthly Summary", [["Month","Total Prints"],...exportMonthly.map(row=>[row.month,row.prints])]));
  for(const printer of exportPrinters){const rows=exportRows.filter(row=>row.machine_id===printer.machine_id).sort((a,b)=>a.date.localeCompare(b.date));sheets.push(makeSheet(printer.machine_name,[["Date","Printer","Machine ID","Prints"],...rows.map(row=>[row.date,row.machine_name,row.machine_id,row.prints])]));}
  const workbook='<?xml version="1.0" encoding="UTF-8"?><?mso-application progid="Excel.Sheet"?><Workbook xmlns="urn:schemas-microsoft-com:office:spreadsheet" xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet">'+sheets.join("")+"</Workbook>";
  const blob=new Blob(["\uFEFF",workbook],{type:"application/vnd.ms-excel;charset=utf-8"});const url=URL.createObjectURL(blob);const link=document.createElement("a");link.href=url;link.download=(allRows?"printer-reports-all-":"printer-reports-filtered-")+today()+".xls";link.click();URL.revokeObjectURL(url);
 }
 function exportLiveToday(){
  const selected=liveTodayDetail?.machines.filter(machine=>liveTodayMachine==="all"||String(machine.machine_id)===liveTodayMachine)??[];
  if(!selected.length){setError("No printer data is available for Live Today.");return;}
  const rows=selected.flatMap(machine=>machine.slots.map(slot=>[liveTodayDetail?.date??today(),machine.machine_name,String(machine.machine_id),machine.ip,slot.time,String(slot.clicks)]));
  csvDownload("live-today-"+(liveTodayDetail?.date??today())+".csv",[["Date","Printer","Machine ID","IP Address","30-minute interval","Prints"],...rows]);
 }
 function exportAnalytics(){const rows=analyticsReport?.intervals??[];if(!rows.length){setError("No analytics intervals are available for the selected date range.");return;}csvDownload("printer-analytics-"+today()+".csv",[["Timestamp","Printer","Machine ID","Prints"],...rows.map(x=>[x.timestamp,x.machine_name,String(x.machine_id),String(x.clicks)])]);}
 function setAnalyticsPreset(days:number){const from=dateOffset(days-1);const to=dateOffset(0);setRange(days);setAnalyticsFrom(from);setAnalyticsTo(to);setAnalyticsAppliedFrom(from);setAnalyticsAppliedTo(to);}
 function applyAnalyticsRange(){if(!analyticsFrom||!analyticsTo||analyticsTo<analyticsFrom){setError("Choose a valid date range. The To date must be the same as or later than From.");return;}setAnalyticsAppliedFrom(analyticsFrom);setAnalyticsAppliedTo(analyticsTo);setError("");}
 function updatePaperAlertSettings(update:(current:typeof paperAlertSettings)=>typeof paperAlertSettings){setPaperAlertSettings(current=>update(current));}
 async function requestPaperNotifications(){if("Notification" in window&&Notification.permission==="default"){const permission=await Notification.requestPermission();if(permission!=="granted")setError("Windows notifications were not enabled. In-app paper alerts remain available.");}}
 async function toggleMonitoringPause(){
  const nextPaused=!monitoringPaused;
  setPauseBusy(true);
  try{
   await invoke("set_monitoring_paused",{paused:nextPaused});
   setMonitoringPaused(nextPaused);
   setSnmpState(current=>current?{...current,running:!nextPaused}:current);
  }catch(e){setError(String(e));}
  finally{setPauseBusy(false);}
 }
 const refreshPrinterList=useCallback(async()=>{
  try{const updated=(await loadDashboardRefreshData(dashboardDays)).printers;setPrinters(updated);return updated;}
  catch(e){setError(String(e));throw e;}
 },[dashboardDays,loadDashboardRefreshData]);
 useEffect(()=>{
  localStorage.setItem("pm.machineRefreshMode",machineRefreshMode);
  if(section!=="Printers"||monitoringPaused||!documentVisible||machineRefreshMode==="off")return;
  const seconds=Number(machineRefreshMode);
  if(![30,60,120].includes(seconds))return;
  let loading=false;
  const timer=window.setInterval(()=>{if(loading)return;loading=true;void refreshPrinterList().catch(()=>{}).finally(()=>{loading=false;});},seconds*1000);
  return()=>window.clearInterval(timer);
 },[section,machineRefreshMode,refreshPrinterList,monitoringPaused,documentVisible]);
 useEffect(()=>{
  if(!selectedPrinter)return;
  let active=true;
  setHistoryBusy(true);
  setPrinterHistory(null);
  invoke<Daily>("get_printer_history",{machineId:selectedPrinter.id,days:historyDays})
   .then(data=>{if(active)setPrinterHistory(data);})
   .catch(e=>{if(active)setError(String(e));})
   .finally(()=>{if(active)setHistoryBusy(false);});
  return()=>{active=false;};
 },[selectedPrinter?.id,historyDays]);
 async function savePrinterEdits(event:FormEvent<HTMLFormElement>){
  event.preventDefault();
  if(!editPrinter)return;
  try{
   await invoke("update_printer",{machineId:editPrinter.id,name:editPrinter.name.trim(),ip:editPrinter.ip.trim(),brand:editPrinter.brand.trim(),model:editPrinter.model.trim()});
   const updated=await refreshPrinterList();
   const saved=updated.find(p=>p.id===editPrinter.id);
   if(saved)setSelectedPrinter({...saved,snmp:selectedPrinter?.snmp});
   setEditPrinter(null);
   alert("Printer settings saved.");
  }catch(e){setError(String(e));}
 }
 async function deactivateSelectedPrinter(){
  if(!selectedPrinter)return;
  if(!window.confirm("Deactivate "+selectedPrinter.name+"? It will be hidden from the dashboard and reports. Its history and database records will be preserved."))return;
  try{
   await invoke("deactivate_printer",{machineId:selectedPrinter.id});
   setSelectedPrinter(null);setEditPrinter(null);
   await refreshPrinterList();
   await refresh();
   alert("Printer deactivated. Its existing records have been preserved.");
  }catch(e){setError(String(e));}
 }
 async function refreshSelectedPrinter(){if(!selectedPrinter)return;setDetailBusy(true);try{const info=await invoke<SnmpInfo>("snmp_probe_printer",{ip:selectedPrinter.ip});setSelectedPrinter(current=>current?{...current,snmp:info}:current);await refresh();}catch(e){setError(String(e));}finally{setDetailBusy(false);}}
 async function pingSelectedPrinter(){if(!selectedPrinter)return;setDetailBusy(true);try{const result=await invoke<{ip:string;online:boolean;method:string}>("ping_printer",{ip:selectedPrinter.ip});alert(result.ip+" · "+(result.online?"Online":"Offline")+" · "+result.method);}catch(e){setError(String(e));}finally{setDetailBusy(false);}}
 const analyticsPeak=analyticsReport?.peak_hour??peak;
 const activePrinter=printers.length;
 return <div className="app-shell">
  <aside className="sidebar"><div className="brand"><div className="brand-mark">P</div><div><div className="brand-title">Printer Manager</div><div className="brand-subtitle">LOCAL FLEET CONTROL</div></div></div><div className="nav-label">WORKSPACE</div><nav aria-label="Main navigation">{sections.map(s=><button className={section===s?"nav-item active":"nav-item"} key={s} onClick={()=>setSection(s)}><span className="nav-indicator"/>{s}</button>)}</nav>{paperAlertMessages.length>0&&<div className="sidebar-paper-alerts"><strong>Paper empty alerts</strong>{paperAlertMessages.map((message,index)=><div key={index}>⚠ {message}</div>)}<button onClick={()=>setPaperAlertMessages([])}>Dismiss all</button></div>}<div className="sidebar-footer"><span className={"status-dot "+(db?.primary_exists?"good":"")}/>{db?.primary_exists?"Database connected":"Database unavailable"}</div></aside>
  <main className="main-content"><input ref={printerIconInput} type="file" accept="image/png,image/jpeg,image/webp" hidden onChange={e=>{handlePrinterIconSelection(e.target.files?.[0]??null);e.currentTarget.value="";}}/><header className={section==="Overview"?"topbar overview-topbar":"topbar"}><div><div className="eyebrow">PRINT SHOP OPERATIONS</div><h1>{section}</h1></div><div className="top-actions"><span className="connection-status"><i className={"status-dot "+(db?.primary_exists?"good":"")}/>{db?.primary_exists?"SQLite connected":"Database disconnected"}</span>{section==="Overview"&&<div className="overview-inline-stats"><span>Printers <strong>{n(dashboard?.total_machines)}</strong></span><span>Online <strong className="green-text">{n(dashboard?.online)}</strong></span><span>Offline <strong className="red-text">{n(dashboard?.offline)}</strong></span><span>Today’s prints <strong>{n(dashboard?.today_prints)}</strong></span></div>}<button className="refresh-button" onClick={()=>void refresh()} disabled={busy}>{busy?"Refreshing…":"↻ Refresh"}</button><button className="secondary-button" onClick={()=>void toggleMonitoringPause()} disabled={pauseBusy} title="Pause or resume automatic printer polling and analytics readings">{pauseBusy?"Please wait…":monitoringPaused?"▶ Resume":"Ⅱ Pause"}</button></div></header>
  {error&&<div className="error-banner"><span>{error}</span><button onClick={()=>setError("")}>×</button></div>}
  {section==="Overview"&&<><section className="summary-card"><div className="summary-heading"><div><span className="eyebrow">PRINT ACTIVITY SUMMARY</span><h3>Last {dashboardDays} days · All printers</h3></div><span className="summary-period">{n((dashboardDaily?.data??[]).reduce((sum,item)=>sum+item.clicks,0))} total impressions</span></div><BarChart data={dashboardDaily?.data??[]}/></section><section className="fleet-controls"><div className="filter-group"><button className={dashboardFilter==="All"?"filter-button selected":"filter-button"} onClick={()=>setDashboardFilter("All")}>All</button><button className={dashboardFilter==="Online"?"filter-button selected":"filter-button"} onClick={()=>setDashboardFilter("Online")}>Online</button><button className={dashboardFilter==="Offline"?"filter-button selected":"filter-button"} onClick={()=>setDashboardFilter("Offline")}>Offline</button></div><label className="sort-control">Sort:<select value={dashboardSort} onChange={e=>setDashboardSort(e.target.value)}><option value="clicks-desc">Selected day clicks high→low</option><option value="clicks-asc">Selected day clicks low→high</option><option value="online-first">Online first</option><option value="offline-first">Offline first</option><option value="name-asc">By Name A→Z</option><option value="name-desc">By Name Z→A</option></select></label><span className="device-count">{dashboardFilter==="All"?fleet.length:dashboardFleet.length} Devices · {fleet.filter(p=>p.online).length} Online</span></section><section className="dashboard-printer-grid">{dashboardFleet.map(p=><PrinterCard printer={p} key={p.id} onOpen={setSelectedPrinter}/>)}</section>{!dashboardFleet.length&&<div className="empty-fleet"><div className="empty-printer-icon">▤</div><h3>No printers to display</h3><p>Change the Online/Offline filter or add a printer from the Printers section.</p><button className="primary-button" onClick={()=>setSection("Printers")}>Manage printers</button></div>}</>}
  {section==="Printers"&&<><section className="fleet-toolbar"><div className="toolbar-title"><span className="eyebrow">DEVICE FLEET</span><h2>{activePrinter} configured printers</h2></div><div className="panel-actions"><span className="muted-text">SNMP refresh: {snmpState?.interval_seconds??60}s</span><button className="secondary-button" onClick={()=>void refreshPrinterList()} disabled={busy}>↻ Refresh list</button><button className="primary-button" onClick={()=>setShowAddPrinter(!showAddPrinter)}>{showAddPrinter?"Close":"＋ Add Printer"}</button></div></section><section className="printer-list-controls"><label className="printer-search">Search printers<input value={printerSearch} onChange={e=>setPrinterSearch(e.target.value)} placeholder="Name, brand, model, IP or serial…"/></label><label className="sort-control">Sort:<select value={printerSort} onChange={e=>setPrinterSort(e.target.value)}><option value="name-asc">Name A–Z</option><option value="name-desc">Name Z–A</option><option value="online-first">Online first</option><option value="offline-first">Offline first</option><option value="clicks-desc">Today clicks high–low</option><option value="clicks-asc">Today clicks low–high</option><option value="total-desc">Total counter high–low</option><option value="total-asc">Total counter low–high</option></select></label><label className="sort-control">Auto-refresh list:<select value={machineRefreshMode} onChange={e=>setMachineRefreshMode(e.target.value)}><option value="off">Off</option><option value="30">30 seconds</option><option value="60">60 seconds</option><option value="120">120 seconds</option></select></label><span className="muted-text">{filteredPrinterFleet.length} of {fleet.length} printers shown</span></section>{showAddPrinter&&<section className="panel add-printer-panel"><div className="panel-heading"><div><span className="eyebrow">DEVICE CONFIGURATION</span><h2>Add new printer</h2></div></div><form className="add-printer-form" onSubmit={addPrinter}><label>Printer name<input value={newPrinter.name} onChange={e=>setNewPrinter({...newPrinter,name:e.target.value})} required placeholder="e.g. Xerox C550"/></label><label>Brand<input value={newPrinter.brand} onChange={e=>setNewPrinter({...newPrinter,brand:e.target.value})} placeholder="e.g. Xerox"/></label><label>Model<input value={newPrinter.model} onChange={e=>setNewPrinter({...newPrinter,model:e.target.value})} placeholder="e.g. C550"/></label><label>IP address<input value={newPrinter.ip} onChange={e=>setNewPrinter({...newPrinter,ip:e.target.value})} required placeholder="e.g. 192.168.1.50"/></label><div className="printer-icon-picker"><span>Printer icon</span><div className="printer-icon-preview">{printerIconPreview?<img src={printerIconPreview} alt="Selected printer icon"/>:"▤"}</div><button type="button" className="secondary-button" onClick={()=>{setIconTarget("new");printerIconInput.current?.click();}}>Browse image…</button>{pendingPrinterIcon&&<button type="button" className="text-button" onClick={()=>{setPendingPrinterIcon(null);setPrinterIconPreview("");}}>Remove</button>}<small>PNG, JPG or WebP · max 2 MB · copied into project data/printer-icons</small></div><label>Printer type<select value={newPrinter.isColor} onChange={e=>setNewPrinter({...newPrinter,isColor:e.target.value})}><option value="1">Color</option><option value="0">Black & white</option></select></label><div className="add-printer-actions"><button type="button" className="secondary-button" onClick={()=>setShowAddPrinter(false)}>Cancel</button><button type="submit" className="primary-button">Save printer</button></div></form><p className="muted-text">The printer is inserted into your existing machines table. No database schema changes are made.</p></section>}<section className="printer-grid">{filteredPrinterFleet.map(p=><PrinterCard printer={p} key={p.id} onOpen={setSelectedPrinter}/>)}</section>{!filteredPrinterFleet.length&&<div className="empty-fleet"><h3>{printerSearch?"No matching printers":"No printer records loaded"}</h3><p>{printerSearch?"Try another printer name, brand, model, IP address or serial number.":"Check that the original SQLite database is in the configured data folder."}</p></div>}</>}
  {section==="Analytics"&&<><section className="toolbar-row analytics-toolbar"><div className="range-tabs">{[1,7,30,90].map(d=><button className={range===d?"selected":""} key={d} onClick={()=>setAnalyticsPreset(d)}>{d===1?"Today":d===7?"7 days":d===30?"30 days":"90 days"}</button>)}</div><div className="analytics-custom-range"><label>From<input type="date" value={analyticsFrom} onChange={e=>setAnalyticsFrom(e.target.value)}/></label><label>To<input type="date" value={analyticsTo} onChange={e=>setAnalyticsTo(e.target.value)}/></label><button className="secondary-button" onClick={applyAnalyticsRange}>Apply</button></div><label className="analytics-machine-filter">Printer<select value={analyticsMachine} onChange={e=>setAnalyticsMachine(e.target.value)}><option value="all">All printers</option>{(analyticsReport?.machine_breakdown??[]).map(p=><option key={p.machine_id} value={p.machine_id}>{p.machine_name}</option>)}</select></label><button className="secondary-button" onClick={exportAnalytics}>Export CSV</button></section>{analyticsLoading&&!analyticsReport&&<p className="muted-text">Loading analytics…</p>}<section className="kpi-grid"><div className="kpi-card"><span>Peak hour</span><strong>{analyticsPeak?.hour===null||analyticsPeak?.hour===undefined?"—":String(analyticsPeak.hour).padStart(2,"0")+":00"}</strong><small>{n(analyticsPeak?.clicks)} prints in busiest hour</small></div><div className="kpi-card"><span>Tracked intervals today</span><strong>{Object.keys(live).length}</strong><small>30-minute buckets since today's app opening</small></div><div className="kpi-card"><span>Range total</span><strong>{n(analyticsReport?.total)}</strong><small>Selected date range and printer filter</small></div><div className="kpi-card"><span>Daily average</span><strong>{n(Math.round((analyticsReport?.total??0)/Math.max(1,analyticsReport?.daily.length??1)))}</strong><small>Prints per calendar day</small></div></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">HISTORICAL ACTIVITY</span><h2>Daily print volume</h2></div><span className="muted-text">{analyticsAppliedFrom} → {analyticsAppliedTo}</span></div><BarChart data={analyticsReport?.daily??daily?.data??[]}/></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">AUTOMATIC ANALYSIS</span><h2>Usage insights</h2></div></div><div className="analytics-insights"><div><span>Trend vs previous period</span><strong>{analyticsReport?.previous_total?(((analyticsReport.total-analyticsReport.previous_total)/analyticsReport.previous_total)>=0?"↑ ":"↓ ")+Math.abs((analyticsReport.total-analyticsReport.previous_total)/analyticsReport.previous_total*100).toFixed(1)+"%":"Not enough previous-period data"}</strong></div><div><span>Busiest weekday</span><strong>{analyticsReport?.busiest_day.day??"—"} · {n(analyticsReport?.busiest_day.clicks)}</strong></div><div><span>Quietest hour</span><strong>{analyticsReport?.quietest_hour.hour===null||analyticsReport?.quietest_hour.hour===undefined?"—":String(analyticsReport.quietest_hour.hour).padStart(2,"0")+":00"}</strong></div><div><span>Selected printer</span><strong>{analyticsMachine==="all"?"All printers":analyticsReport?.machine_breakdown.find(p=>String(p.machine_id)===analyticsMachine)?.machine_name??"Selected printer"}</strong></div><div><span>Business-hours utilization · 7 AM–7 PM</span><strong>{analyticsReport?.business_hours_utilization.toFixed(1)??"—"}%</strong></div></div><ul className="analytics-insight-list">{(analyticsReport?.insights??[]).map((insight,index)=><li key={index}>{insight}</li>)}</ul></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">WEEKLY PATTERN</span><h2>Prints by day of week</h2></div></div><div className="weekday-breakdown">{(analyticsReport?.weekday_totals??[]).map(item=><div key={item.day}><span>{item.day}</span><div><i style={{width:(item.clicks/Math.max(1,...(analyticsReport?.weekday_totals??[]).map(x=>x.clicks))*100)+"%"}}/></div><strong>{n(item.clicks)}</strong></div>)}</div></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">WEEKLY PATTERN</span><h2>Activity heatmap · 30-minute slots</h2></div></div><div className="heatmap-wrap"><div className="heatmap">{(analyticsReport?.heatmap.days??heatmap?.days??[]).map((day,i)=><div className="heat-row" key={day}><b>{day}</b>{(analyticsReport?.heatmap.slots[i]??heatmap?.slots[i]??[]).map((v,j)=><i key={j} title={day+" "+String(Math.floor(j/2)).padStart(2,"0")+":"+(j%2?"30":"00")+" · "+v+" prints"} style={{opacity:v?Math.max(.18,Math.min(1,v/Math.max(1,...(analyticsReport?.heatmap.slots.flat()??[1])))):.06}}/>)}</div>)}</div></div><p className="muted-text">Each cell represents a 30-minute period. Empty cells indicate no recorded prints for the selected printer and date range.</p></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">PRINTER COMPARISON</span><h2>Machine breakdown</h2></div></div><div className="analytics-machine-list">{(analyticsReport?.machine_breakdown??[]).map(machine=><div className="analytics-machine-row" key={machine.machine_id}><div className="analytics-machine-info"><strong>{machine.machine_name}</strong><small>{machine.ip} · {machine.active===0?"Inactive":"Active"}</small><b>{n(machine.total)} prints</b><small>Daily average: {machine.daily_average.toFixed(1)} · Peak slots: {machine.top_slots.filter(x=>x.clicks>0).map(x=>x.time+" ("+n(x.clicks)+")").join(", ")||"—"}</small></div><div className="analytics-slot-bars">{machine.slots.map((value,index)=><i key={index} title={String(Math.floor(index/2)).padStart(2,"0")+":"+(index%2?"30":"00")+" · "+n(value)} style={{height:(value/Math.max(1,...machine.slots)*100)+"%"}}/>)}</div></div>)}</div></section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">DAILY DETAIL</span><h2>Daily breakdown · 30-minute intervals</h2></div></div>{(analyticsReport?.daily_details.length??0)>31?<p className="muted-text">Daily interval breakdown is limited to 31 days. Select a shorter date range to view each day's 30-minute activity.</p>:<div className="analytics-daily-list">{(analyticsReport?.daily_details??[]).slice().reverse().map(day=><div className="analytics-daily-row" key={day.date}><div><strong>{day.date}</strong><small>{n(day.total)} prints</small></div><div className="analytics-slot-bars">{day.slots.map((value,index)=><i key={index} title={String(Math.floor(index/2)).padStart(2,"0")+":"+(index%2?"30":"00")+" · "+n(value)} style={{height:(value/Math.max(1,...day.slots)*100)+"%"}}/>)}</div></div>)}</div>}</section><section className="panel"><div className="panel-heading"><div><span className="eyebrow">LIVE TODAY</span><h2>Recorded 30-minute intervals</h2><p className="muted-text">{liveTodayDetail?.date??today()} · Zero-filled intervals from app opening</p></div><div className="live-today-actions"><label className="analytics-machine-filter">Printer<select value={liveTodayMachine} onChange={e=>setLiveTodayMachine(e.target.value)}><option value="all">All printers</option>{(liveTodayDetail?.machines??[]).map(machine=><option key={machine.machine_id} value={machine.machine_id}>{machine.machine_name}</option>)}</select></label><button className="secondary-button" onClick={exportLiveToday}>Export Live Today CSV</button></div></div>{liveTodayLoading&&!liveTodayDetail&&<p className="muted-text">Loading Live Today…</p>}{liveTodayMachine==="all"?<><div className="live-grid">{(liveTodayDetail?.slots??Object.entries(live).map(([time,clicks])=>({time,clicks}))).map(slot=><div key={slot.time}><span>{slot.time}</span><strong>{n(slot.clicks)}</strong></div>)}</div><div className="analytics-machine-list live-printer-list">{(liveTodayDetail?.machines??[]).map(machine=><div className="analytics-machine-row" key={machine.machine_id}><div className="analytics-machine-info"><strong>{machine.machine_name}</strong><small>{machine.ip} · {machine.active===0?"Inactive":"Active"}</small><b>{n(machine.total)} prints today</b></div><div className="live-grid live-machine-grid">{machine.slots.map(slot=><div key={slot.time}><span>{slot.time}</span><strong>{n(slot.clicks)}</strong></div>)}</div></div>)}</div></>:<>{(()=>{const machine=liveTodayDetail?.machines.find(item=>String(item.machine_id)===liveTodayMachine);return machine?<><div className="live-machine-summary"><strong>{machine.machine_name}</strong><span>{machine.ip}</span><b>{n(machine.total)} prints today</b></div><div className="live-grid">{machine.slots.map(slot=><div key={slot.time}><span>{slot.time}</span><strong>{n(slot.clicks)}</strong></div>)}</div></>:<p className="muted-text">No printer data is available.</p>;})()}</>}{!liveTodayDetail&&<p className="muted-text">Live Today data is not available yet.</p>}</section></>}

  {section==="Reports"&&<><section className="panel"><div className="panel-heading"><div><span className="eyebrow">ADVANCED REPORTS</span><h2>Print history</h2><p className="muted-text">{reportLoading?"Refreshing report data…":reportLoadedAt?"Data loaded: "+reportLoadedAt:"Report data not loaded"}</p></div><div className="panel-actions"><button className="secondary-button" onClick={()=>void loadReports()} disabled={reportLoading}>{reportLoading?"Refreshing…":"Refresh data"}</button><button className="secondary-button" onClick={exportReports}>Export filtered CSV</button><button className="secondary-button" onClick={exportAllReports}>Export All CSV</button><button className="primary-button" onClick={()=>exportReportsExcel(false)}>Export filtered Excel</button><button className="primary-button" onClick={()=>exportReportsExcel(true)}>Export All Excel</button></div></div><div className="report-range-presets"><span>Range</span><button className="secondary-button" onClick={()=>setReportPreset(7)}>7 days</button><button className="secondary-button" onClick={()=>setReportPreset(30)}>30 days</button><button className="secondary-button" onClick={()=>setReportPreset(90)}>90 days</button><button className="secondary-button" onClick={()=>setReportPreset(365)}>1 year</button><button className="secondary-button" onClick={()=>shiftReportRange(-1)} disabled={!canShiftReportRange(-1)}>← Previous period</button><button className="secondary-button" onClick={()=>shiftReportRange(1)} disabled={!canShiftReportRange(1)}>Next period →</button></div><div className="filter-form"><label>Printer<select value={reportMachine} onChange={e=>setReportMachine(e.target.value)}><option value="all">All printers</option>{printers.map(p=><option value={p.id} key={p.id}>{p.name}</option>)}</select></label><label>From<input type="date" value={reportFrom} onChange={e=>setReportFrom(e.target.value)}/></label><label>To<input type="date" max={today()} value={reportTo} onChange={e=>setReportTo(e.target.value)}/></label><button className="secondary-button" onClick={()=>{setReportFrom("");setReportTo(today());setReportMachine("all");}}>Clear filters</button></div><p className="muted-text">Daily history covers the latest 365 days. Custom dates, printer filters and period navigation apply to every view and filtered export. Export All ignores the selected filters.</p><div className="report-summary-grid"><div><span>Total prints</span><strong>{n(filteredReports.reduce((sum,row)=>sum+row.prints,0))}</strong></div><div><span>Monthly periods</span><strong>{monthlyReports.length}</strong></div><div><span>Printers included</span><strong>{printerReportTotals.length}</strong></div></div><div className="report-view-tabs"><span>View</span><button className={reportView==="line"?"selected":""} onClick={()=>setReportView("line")}>Line chart</button><button className={reportView==="bar"?"selected":""} onClick={()=>setReportView("bar")}>Bar chart</button><button className={reportView==="table"?"selected":""} onClick={()=>setReportView("table")}>Table</button></div>{reportView!=="table"&&<><section className="report-visual-panel"><div className="panel-heading"><div><span className="eyebrow">MONTHLY AGGREGATION</span><h3>Combined monthly print volume</h3></div></div>{reportView==="line"?<ReportLineChart data={monthlyReports}/>:<div className="report-month-chart">{monthlyReports.map(row=><div className="report-month-column" key={row.month} title={row.month+": "+n(row.prints)}><strong>{n(row.prints)}</strong><i style={{height:(row.prints/Math.max(1,...monthlyReports.map(item=>item.prints))*100)+"%"}}/><small>{row.month}</small></div>)}</div>}</section><section className="report-visual-panel"><div className="panel-heading"><div><span className="eyebrow">PRINTER COMPARISON</span><h3>Print volume by printer</h3></div></div><div className="report-printer-bars">{printerReportTotals.map(row=><div className="report-printer-bar" key={row.machine_id} title={row.machine_name+": "+n(row.prints)+" prints"}><span>{row.machine_name}</span><i><b style={{width:(row.prints/Math.max(1,...printerReportTotals.map(item=>item.prints))*100)+"%"}}/></i><strong>{n(row.prints)}</strong></div>)}</div></section></>}{reportView==="table"&&<div className="table-wrap"><table><thead><tr><th>Date</th><th>Printer</th><th>Machine ID</th><th className="numeric">Prints</th></tr></thead><tbody>{filteredReports.slice().sort((a,b)=>b.date.localeCompare(a.date)).map((r,i)=><tr key={r.machine_id+"-"+r.date+"-"+i}><td>{r.date}</td><td>{r.machine_name}</td><td>{r.machine_id}</td><td className="numeric">{n(r.prints)}</td></tr>)}</tbody></table></div>}<div className="table-footer">{filteredReports.length} report rows · {reports.length} rows available for Export All</div></section></>}
  {section==="Consumables"&&<><section className="panel"><div className="panel-heading"><div><span className="eyebrow">MAINTENANCE</span><h2>{consumableView==="inventory"?"Maintenance – Consumables":consumableView==="yield"?"Yield Summary":"Consumable Replacement Log"}</h2></div><div className="panel-actions"><button className={consumableView==="inventory"?"secondary-button selected":"secondary-button"} onClick={()=>setConsumableView("inventory")}>Consumables</button><button className={consumableView==="yield"?"secondary-button selected":"secondary-button"} onClick={()=>setConsumableView("yield")}>Yield Summary</button><button className={consumableView==="logs"?"secondary-button selected":"secondary-button"} onClick={()=>setConsumableView("logs")}>Replacement Log</button><button className="secondary-button" onClick={()=>void refresh()}>Refresh</button><button className="primary-button" onClick={()=>void seedConsumables()}>Add missing master items</button></div></div><div className="filter-form"><label>Filter printer<select value={consumableMachine} onChange={e=>setConsumableMachine(e.target.value)}><option value="all">All Machines</option>{printers.map(p=><option value={p.id} key={p.id}>{p.name}</option>)}</select></label>{consumableView==="inventory"&&consumableLayout==="table"&&<label>Category<select value={category} onChange={e=>setCategory(e.target.value)}><option value="all">All categories</option>{Array.from(new Set(consumables.map(c=>c.category))).sort().map(c=><option key={c} value={c}>{c}</option>)}</select></label>}</div>{consumableView==="inventory"&&<div className="consumable-layout-toggle"><span>View</span><button className={consumableLayout==="cards"?"selected":""} onClick={()=>setConsumableLayout("cards")}>Machine cards</button><button className={consumableLayout==="table"?"selected":""} onClick={()=>setConsumableLayout("table")}>Table</button></div>}{consumableView==="logs"?<div className="table-wrap"><table><thead><tr><th>Date</th><th>Printer</th><th>Consumable</th><th>Old</th><th>New</th><th>Yield used</th><th>Note</th></tr></thead><tbody>{logs.filter(l=>consumableMachine==="all"||String(l.machine_id)===consumableMachine).map((l,i)=><tr key={i}><td>{l.ts}</td><td>{machineName(l.machine_id)}</td><td>{l.name}</td><td>{n(l.old_counter)}</td><td>{n(l.new_counter)}</td><td>{n(l.yield_used)}</td><td>{l.note}</td></tr>)}</tbody></table></div>:consumableView==="yield"?<div className="table-wrap"><table><thead><tr><th>Printer</th><th>Consumable</th><th>Category</th><th>Last Counter</th><th>Used</th><th>% Used</th><th>Total yield used</th><th>Replacement events</th><th>Latest reset counter</th></tr></thead><tbody>{yieldSummary.filter(x=>consumableMachine==="all"||String(x.machine_id)===consumableMachine).map(x=><tr key={x.machine_id+"-"+x.code}><td>{machineName(x.machine_id)}</td><td>{x.name}</td><td>{x.category}</td><td>{n(x.latest_counter)}</td><td>{n(x.current_used)}</td><td>{x.percent_used===null?"—":x.percent_used.toFixed(1)+"%"}</td><td>{n(x.yield_used)}</td><td>{x.replacements}</td><td>{n(x.latest_counter)}</td></tr>)}</tbody></table></div>:consumableLayout==="cards"?<div className="consumable-machine-grid">{Array.from(new Set(consumables.filter(item=>consumableMachine==="all"||String(item.machine_id)===consumableMachine).map(item=>item.machine_id))).map(machineId=>{const machineItems=consumables.filter(item=>item.machine_id===machineId);const machine=printers.find(p=>p.id===machineId);return <ConsumableMachineCard key={machineId} machineName={machineName(machineId)} ip={machine?.ip??""} currentCounter={machine?.current_counter?.total_impressions??0} items={machineItems} busyKey={consumableActionBusy} formatNumber={n} onNote={item=>void editNote(item)} onAction={(item,action)=>void recordConsumableAction(item,action)} onRefresh={()=>void refresh()}/>;})}</div>:<div className="table-wrap"><table><thead><tr><th>Printer</th><th>Part</th><th>Category</th><th>Last counter</th><th>Current counter</th><th>Used clicks</th><th>Note</th><th>Actions</th></tr></thead><tbody>{filteredConsumables.map(item=><tr key={item.machine_id+"-"+item.code}><td>{machineName(item.machine_id)}</td><td><strong>{item.name}</strong><small className="table-sub">{item.code}</small></td><td><span className="category-tag">{item.category}</span></td><td>{n(item.last_counter)}</td><td>{n(printers.find(p=>p.id===item.machine_id)?.current_counter?.total_impressions??0)}</td><td>{n(Math.max(0,(printers.find(p=>p.id===item.machine_id)?.current_counter?.total_impressions??0)-item.last_counter))}</td><td>{item.note||"—"}</td><td><button className="table-action" onClick={()=>void editNote(item)}>Note</button><button className="table-action" onClick={()=>void resetItem(item)}>Reset</button></td></tr>)}</tbody></table></div>}<div className="table-footer">{consumableView==="logs"?logs.filter(l=>consumableMachine==="all"||String(l.machine_id)===consumableMachine).length:consumableView==="yield"?yieldSummary.filter(x=>consumableMachine==="all"||String(x.machine_id)===consumableMachine).length:consumableLayout==="table"?filteredConsumables.length:consumables.filter(item=>consumableMachine==="all"||String(item.machine_id)===consumableMachine).length} records · Existing consumables database only; no schema changes</div></section></>}
  {section==="Settings"&&<><section className="panel paper-alert-settings"><div className="panel-heading"><div><span className="eyebrow">PAPER EMPTY ALERTS</span><h2>Alert preferences</h2></div><details className="alert-settings-menu"><summary>Settings</summary><div className="alert-settings-popup"><span className="eyebrow">PAPER EMPTY ALERTS</span><h2>Alert preferences</h2><label className="setting-row"><span>Enable all paper alerts</span><input type="checkbox" checked={paperAlertSettings.enabled} onChange={e=>{updatePaperAlertSettings(v=>({...v,enabled:e.target.checked}));if(e.target.checked)void requestPaperNotifications();}}/></label><p className="muted-text">Alerts appear inside Printer Manager and as Windows notifications when notification permission is granted. Alert settings are saved on this PC.</p>{fleet.map(p=>{const config=paperAlertSettings.printers[String(p.id)]??{enabled:true,trays:{}};const trays=Object.entries(p.snmp?.trays??{});return <div className="paper-printer-settings" key={p.id}><label className="setting-row"><strong>{p.name}</strong><span>Printer alerts <input type="checkbox" checked={config.enabled!==false} onChange={e=>updatePaperAlertSettings(v=>({...v,printers:{...v.printers,[String(p.id)]:{...config,enabled:e.target.checked}}}))}/></span></label>{trays.length?trays.map(([key,tray])=><label className="setting-row paper-tray-setting" key={key}><span>{tray.name} · {tray.status}</span><span>Alert <input type="checkbox" checked={config.trays[key]!==false} onChange={e=>updatePaperAlertSettings(v=>({...v,printers:{...v.printers,[String(p.id)]:{...config,trays:{...config.trays,[key]:e.target.checked}}}}))}/></span></label>):<p className="muted-text">Tray information not available yet; wait for an SNMP poll.</p>}</div>;})}</div></details></div></section><section className="settings-grid"><div className="panel"><span className="eyebrow">APPEARANCE</span><h2>Interface settings</h2><label className="setting-row"><span>Theme</span><select value={theme} onChange={e=>setTheme(e.target.value)}><option value="dark">Dark</option><option value="light">Light</option></select></label><label className="setting-row"><span>Counter refresh</span><select value={snmpRefreshSeconds} onChange={e=>setSnmpRefreshSeconds(Number(e.target.value))}><option value={5}>5 seconds</option><option value={15}>15 seconds</option><option value={30}>30 seconds</option><option value={60}>60 seconds (1 minute)</option><option value={120}>2 minutes</option><option value={300}>5 minutes</option><option value={600}>10 minutes</option><option value={900}>15 minutes</option></select></label><label className="setting-row"><span>Toner refresh</span><select value={tonerRefreshSeconds} onChange={e=>setTonerRefreshSeconds(Number(e.target.value))}><option value={5}>5 seconds</option><option value={15}>15 seconds</option><option value={30}>30 seconds</option><option value={60}>60 seconds (1 minute)</option><option value={120}>2 minutes</option><option value={300}>5 minutes</option><option value={600}>10 minutes</option><option value={900}>15 minutes</option></select></label><label className="setting-row"><span>Paper tray refresh</span><select value={trayRefreshSeconds} onChange={e=>setTrayRefreshSeconds(Number(e.target.value))}><option value={5}>5 seconds</option><option value={15}>15 seconds</option><option value={30}>30 seconds</option><option value={60}>60 seconds (1 minute)</option><option value={120}>2 minutes</option><option value={300}>5 minutes</option><option value={600}>10 minutes</option><option value={900}>15 minutes</option></select></label><label className="setting-row"><span>Error & alert refresh</span><select value={errorRefreshSeconds} onChange={e=>setErrorRefreshSeconds(Number(e.target.value))}><option value={5}>5 seconds</option><option value={15}>15 seconds</option><option value={30}>30 seconds</option><option value={60}>60 seconds (1 minute)</option><option value={120}>2 minutes</option><option value={300}>5 minutes</option><option value={600}>10 minutes</option><option value={900}>15 minutes</option></select></label><p className="muted-text">Printer reachability (ping) follows the counter refresh interval. Counter, toner, paper tray and error information are read on their own schedules. Previous readings remain visible between refreshes. Settings are saved in this Windows user profile.</p></div><div className="panel"><span className="eyebrow">ENGINE STATUS</span><h2>Rust application</h2><div className="setting-row"><span>Engine</span><strong>{engine?.engine??"—"}</strong></div><div className="setting-row"><span>Version</span><strong>{engine?.version??"—"}</strong></div><div className="setting-row"><span>SNMP monitoring</span><strong className={snmpState?.running?"green-text":"red-text"}>{snmpState?.running?"Running":"Stopped"}</strong></div><div className="setting-row"><span>SNMP printers</span><strong>{n(snmpState?.printer_count)}</strong></div><div className="setting-row"><span>Last SNMP cycle</span><strong>{snmpState?.last_cycle_at??"—"}</strong></div>{snmpState?.last_error&&<p className="error-text">{snmpState.last_error}</p>}</div></section><section className="panel"><span className="eyebrow">DATABASE LOCATIONS</span><h2>Existing SQLite files</h2><div className="path-row"><span>Primary database</span><strong className={db?.primary_exists?"green-text":"red-text"}>{db?.primary_exists?"Found":"Not found"}</strong><code>{db?.primary_path??"Resolving…"}</code></div><div className="path-row"><span>Consumables database</span><strong className={db?.consumables_exists?"green-text":"red-text"}>{db?.consumables_exists?"Found":"Not found"}</strong><code>{db?.consumables_path??"Resolving…"}</code></div><p className="muted-text">The Rust application reads and updates the existing databases. It does not create replacement databases or migrate their schemas automatically.</p><button className="secondary-button" onClick={()=>void refresh()}>Run connection check</button></section><section className="panel database-backup-panel"><div className="panel-heading"><div><span className="eyebrow">DATABASE PROTECTION</span><h2>Automatic daily backups</h2></div><button className="primary-button" onClick={()=>void runDatabaseBackup()} disabled={backupBusy}>{backupBusy?"Creating backup…":"Back Up Now"}</button></div><p className="muted-text">Printer Manager automatically backs up both existing SQLite databases once per day. The latest 7 daily backup sets are retained. Backups use SQLite online backup so the live databases remain in use.</p><div className="diagnostic-grid"><div><span>Backup status</span><strong className={backupStatus?.success?"green-text":backupStatus?.success===false?"red-text":""}>{backupStatus?.success?"Successful":backupStatus?.success===false?"Failed":"Checking…"}</strong></div><div><span>Last backup</span><strong>{backupStatus?.last_backup_at??"Not created yet"}</strong></div><div><span>Primary DB backup</span><strong>{backupStatus?.primary_bytes?(backupStatus.primary_bytes/1024/1024).toFixed(2)+" MB":"—"}</strong></div><div><span>Consumables DB backup</span><strong>{backupStatus?.consumables_bytes?(backupStatus.consumables_bytes/1024/1024).toFixed(2)+" MB":"—"}</strong></div><div><span>Backup sets retained</span><strong>{backupStatus?.retained_backups??"—"} / 7</strong></div></div>{backupStatus?.backup_directory&&<code className="diagnostic-path">{backupStatus.backup_directory}</code>}{backupStatus?.last_error&&<p className="error-text">Backup error: {backupStatus.last_error}</p>}</section><section className="panel database-restore-panel"><div className="panel-heading"><div><span className="eyebrow">DATABASE RECOVERY</span><h2>Restore a backup</h2></div></div><p className="muted-text">Choose a verified daily backup. Restore is scheduled for the next application launch so printer monitoring and database writers are stopped before the live files are replaced. The current databases are preserved as rollback files.</p><div className="filter-form"><label>Backup date<select value={restoreBackupId} onChange={e=>setRestoreBackupId(e.target.value)} disabled={restoreBusy||!backupSets.length}><option value="">Select a backup</option>{backupSets.map(item=><option key={item.id} value={item.id}>{item.id} · {item.created_at}</option>)}</select></label><button className="secondary-button danger-button" onClick={()=>void scheduleDatabaseRestore()} disabled={restoreBusy||!restoreBackupId}>{restoreBusy?"Scheduling…":"Schedule Restore"}</button></div>{restoreBackupId&&backupSets.find(item=>item.id===restoreBackupId)&&<p className="muted-text">Selected backup sizes: Primary {(backupSets.find(item=>item.id===restoreBackupId)!.primary_bytes/1024/1024).toFixed(2)} MB · Consumables {(backupSets.find(item=>item.id===restoreBackupId)!.consumables_bytes/1024/1024).toFixed(2)} MB</p>}{!backupSets.length&&<p className="muted-text">No complete backup sets are available yet. Create a backup before using restore.</p>}{restoreMessage&&<p className={restoreMessage.startsWith("Could not")?"error-text":"green-text"}>{restoreMessage}</p>}</section><section className="panel database-diagnostics"><div className="panel-heading"><div><span className="eyebrow">DATABASE WRITE VERIFICATION</span><h2>Live SQLite write monitor</h2></div><button className="primary-button" onClick={()=>void runDatabaseWriteTest()} disabled={dbTestBusy}>{dbTestBusy?"Testing…":"＋ Run write test"}</button></div><p className="muted-text">This test inserts one timestamp into a dedicated diagnostics table, reads it back, and checks the actual printer-counter and analytics tables. It does not modify printer counters or analytics values.</p>{dbTestError&&<p className="error-text">Write test failed: {dbTestError}</p>}{dbDiagnostics&&<><div className="diagnostic-status"><span className="status-dot good"/><strong>WRITE + READ-BACK SUCCESSFUL</strong><small>Test #{dbDiagnostics.test_id} · {dbDiagnostics.checked_at}</small></div><div className="diagnostic-grid"><div><span>Database file size</span><strong>{(dbDiagnostics.database_bytes/1024/1024).toFixed(2)} MB</strong></div><div><span>Counter records</span><strong>{n(dbDiagnostics.counter_rows)}</strong></div><div><span>Latest counter write</span><strong>{dbDiagnostics.latest_counter_at??"No records yet"}</strong></div><div><span>30-minute analytics rows</span><strong>{n(dbDiagnostics.analytics_rows)}</strong></div><div><span>Latest analytics write</span><strong>{dbDiagnostics.latest_analytics_at??"No records yet"}</strong></div><div><span>Analytics baselines</span><strong>{n(dbDiagnostics.baseline_rows)}</strong></div></div><code className="diagnostic-path">{dbDiagnostics.database_path}</code></>}</section></>}
  {selectedPrinter&&<div className="modal-backdrop" onClick={()=>setSelectedPrinter(null)}><section className="printer-detail-modal" onClick={e=>e.stopPropagation()}><div className="panel-heading"><div><span className="eyebrow">PRINTER DETAILS</span><div className="detail-printer-heading"><div className="printer-icon detail-printer-icon">{selectedPrinter.icon?<img src={selectedPrinter.icon} alt=""/>:"▤"}</div><div><h2>{selectedPrinter.name}</h2><p className="muted-text">{selectedPrinter.brand} {selectedPrinter.model} · {selectedPrinter.ip}</p><button className="secondary-button" onClick={()=>{setIconTarget(selectedPrinter.id);printerIconInput.current?.click();}}>Change printer icon</button><button className="secondary-button" onClick={()=>setEditPrinter({id:selectedPrinter.id,name:selectedPrinter.name,brand:selectedPrinter.brand??"",model:selectedPrinter.model??"",ip:selectedPrinter.ip})}>Edit printer</button></div></div></div><button className="secondary-button" onClick={()=>setSelectedPrinter(null)}>Close</button></div>{editPrinter?.id===selectedPrinter.id&&<form className="printer-edit-form" onSubmit={savePrinterEdits}><h3>Edit printer configuration</h3><label>Printer name<input required value={editPrinter.name} onChange={e=>setEditPrinter(current=>current?{...current,name:e.target.value}:current)}/></label><label>Brand<input value={editPrinter.brand} onChange={e=>setEditPrinter(current=>current?{...current,brand:e.target.value}:current)}/></label><label>Model<input value={editPrinter.model} onChange={e=>setEditPrinter(current=>current?{...current,model:e.target.value}:current)}/></label><label>IP address<input required value={editPrinter.ip} onChange={e=>setEditPrinter(current=>current?{...current,ip:e.target.value}:current)}/></label><div className="panel-actions"><button type="button" className="secondary-button" onClick={()=>setEditPrinter(null)}>Cancel</button><button type="submit" className="primary-button">Save changes</button></div><p className="muted-text">Printer type, serial number, icon and print history are preserved.</p></form>}<section className="printer-history-panel"><div className="panel-heading"><div><span className="eyebrow">PRINT HISTORY</span><h3>Daily clicks</h3></div><div className="range-tabs"><button className={historyDays===7?"selected":""} onClick={()=>setHistoryDays(7)}>7 days</button><button className={historyDays===30?"selected":""} onClick={()=>setHistoryDays(30)}>30 days</button></div></div>{historyBusy?<p className="muted-text">Loading printer history…</p>:<PrinterHistoryCharts data={printerHistory?.data??[]}/>}</section><div className="detail-row"><span>Status</span><strong>{selectedPrinter.online?"Online":"Offline"}</strong></div><div className="detail-row"><span>Serial number</span><strong>{selectedPrinter.snmp?.serial_number||selectedPrinter.serial||"Not available"}</strong></div><div className="detail-row"><span>Current counter</span><strong>{n(selectedPrinter.snmp?.total_impressions??selectedPrinter.current_counter?.total_impressions)}</strong></div><div className="detail-row"><span>Today / Yesterday</span><strong>{n(selectedPrinter.today)} / {n(selectedPrinter.yesterday)}</strong></div><div className="detail-section"><h4>Toner</h4>{Object.entries(selectedPrinter.snmp?.toner??{}).map(([color,item])=><p key={color}>{color}: {item.level}% ({item.status})</p>)}</div><div className="detail-section"><h4>Paper trays</h4>{Object.entries(selectedPrinter.snmp?.trays??{}).map(([key,tray])=><p key={key}>{tray.name}: {tray.status} · {tray.sheets} sheets</p>)}</div><div className="detail-section"><h4>Alerts and errors</h4>{[...(selectedPrinter.snmp?.alerts??[]).map(x=>x.message),...(selectedPrinter.snmp?.errors??[])].map((x,i)=><p className="alert-line" key={i}>{x}</p>)}</div><div className="panel-actions modal-actions"><button className="secondary-button" disabled={detailBusy} onClick={()=>void refreshSelectedPrinter()}>SNMP Refresh</button><button className="secondary-button" disabled={detailBusy} onClick={()=>void pingSelectedPrinter()}>Ping Test</button><button className="primary-button" disabled={detailBusy} onClick={()=>void invoke("open_printer_web_ui",{ip:selectedPrinter.ip}).catch(e=>setError(String(e)))}>Open Web UI</button><button className="secondary-button danger-button" disabled={detailBusy} onClick={()=>void deactivateSelectedPrinter()}>Deactivate printer</button></div><p className="muted-text">Printer information refreshes automatically with the SNMP monitor. This detail view currently preserves the existing database and printer configuration.</p></section></div>}<footer className="page-footer"><span>Printer Manager Rust · v{engine?.version??"0.1.0"}</span><span>Last dashboard sync: {dashboard?.last_sync??"—"}</span></footer></main>
 </div>;
}
