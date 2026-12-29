"use strict";
const profile = crypto.randomUUID();
let port, updateTimer, capturing = false, allowed = false;
let tabs = [], last = new Map();
const send = message => port?.postMessage({profile, ...message});

async function inventory() {
  const windows = await browser.windows.getAll({populate:true, windowTypes:["normal"]});
  const groups = windows.filter(w => !w.incognito).map(w => ({
    name: w.tabs.find(t => t.active)?.title || "",
    bounds: {x:w.left,y:w.top,width:w.width,height:w.height},
    tabs: w.tabs.map(t => ({
      id:String(t.id), title:t.title || "", url:t.url || "", selected:t.active,
      used:Math.floor(t.lastAccessed || 0), discarded:t.discarded
    }))
  }));
  tabs=groups.flatMap(w=>w.tabs);
  const live = new Set(tabs.map(t=>t.id));
  for(const id of last.keys()) if(!live.has(id)) last.delete(id);
  send({type:"inventory",windows:groups});
}

function schedule() {
  if (updateTimer) return;
  updateTimer=setTimeout(()=>{updateTimer=undefined; inventory().catch(()=>{});},280);
}

async function execute({type,sequence,id,url,op,retry,capture}) {
  if(typeof capture==="boolean") allowed=capture;
  if(type==="policy") return;
  if(retry) {
    setTimeout(()=>{schedule();send({type:"poll"});},3000);
    return;
  }
  if(sequence) {
    let ok=false;
    try {
      const tab=await browser.tabs.get(Number(id));
      if(!tab.incognito && tab.url===url) {
        if(op==="focus") {
          await browser.tabs.update(tab.id,{active:true});
          await browser.windows.update(tab.windowId,{focused:true});
          ok=true;
        } else if(op==="close") {
          await browser.tabs.remove(tab.id);
          ok=true;
        }
      }
    } catch (_) {}
    send({type:"result",sequence,ok});
    schedule();
  }
  send({type:"poll"});
}

// Never select, reload or wake a discarded tab. Sample one eligible tab per
// timer tick. A navigation or tab closure during capture invalidates the image.
async function preview() {
  if(!port || !allowed || capturing) return;
  const due=t=>{
    if(t.discarded || !/^https?:/.test(t.url)) return false;
    const prev=last.get(t.id);
    return !prev || prev.url!==t.url || (t.selected && Date.now()-prev.at>120000);
  };
  const t=tabs.find(t=>t.selected && due(t)) || tabs.find(due);
  if(!t) return;
  capturing=true;
  last.set(t.id,{url:t.url,at:Date.now()});
  try {
    const id=Number(t.id);
    const live=await browser.tabs.get(id);
    if(live.discarded || live.incognito || live.url!==t.url) return;
    const scale=Math.min(0.35,560/Math.max(1,live.width),360/Math.max(1,live.height));
    const data=await browser.tabs.captureTab(id,{format:"jpeg",quality:55,scale});
    const check=await browser.tabs.get(id);
    if(check.url===t.url && data.length<320000) send({type:"preview",id:t.id,url:t.url,jpeg:data.split(",")[1]});
  } catch (_) {} finally { capturing=false; }
}

function connect() {
  port=browser.runtime.connectNative("io.echelon.desktop_command");
  port.onDisconnect.addListener(()=>{port=null;allowed=false;setTimeout(connect,15000);});
  port.onMessage.addListener(execute);
  inventory().then(()=>send({type:"poll"})).catch(()=>port?.disconnect());
}
for(const event of [browser.tabs.onActivated,browser.tabs.onCreated,browser.tabs.onRemoved,
  browser.tabs.onAttached,browser.tabs.onMoved,browser.windows.onFocusChanged]) event.addListener(schedule);
browser.tabs.onUpdated.addListener(schedule,{properties:["title","url","discarded"]});
setInterval(preview,5000);
connect();
