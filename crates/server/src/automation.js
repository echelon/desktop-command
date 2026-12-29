// JXA only supplies the Apple Events glue. Never interpolate titles/URLs into code.
function run(argv) {
    const [bundle, driver, op, want, guard] = argv;
    const a = Application(bundle);
    if (!a.running()) throw Error("Application quit");
    const scan = op === "scan";
    function get(f, fallback = "") { try { return f() ?? fallback; } catch (_) { return fallback; } }
    function apply(target, focus) {
        if (op === "close") a.close(target);
        else { focus(); a.activate(); }
        return "ok";
    }
    if (driver === "chromium") {
        // Bulk reads avoid one IPC round trip per tab.
        const ids = a.windows.tabs.id();
        if (!scan) {
            for (let i=0; i<ids.length; i++) {
                const j=ids[i].findIndex(x => String(x) === want);
                if (j < 0) continue;
                // Restoring a minimized window reorders the window list. Pin
                // subsequent operations to the original window and tab IDs.
                const w=a.windows.byId(a.windows[i].id()), t=w.tabs[j];
                if (w.mode()==="incognito" || String(t.id())!==want || t.url()!==guard)
                    throw Error("Tab changed");
                return apply(w.tabs.byId(t.id()), () => {
                    w.activeTabIndex=j+1;
                    if (w.minimized()) w.minimized=false;
                    w.index=1;
                    if (String(w.activeTab.id())!==want) throw Error("Tab moved");
                });
            }
            throw Error("Gone");
        }
        const names=a.windows.name(), bounds=a.windows.bounds(), current=a.windows.activeTabIndex(),
              titles=a.windows.tabs.title(), urls=a.windows.tabs.url(), modes=a.windows.mode();
        // A tab may move between the bulk property reads. Never zip shifted arrays.
        if (JSON.stringify(ids)!==JSON.stringify(a.windows.tabs.id())) throw Error("Inventory changed");
        return JSON.stringify(ids.map((list,i)=>({
            name:names[i], bounds:bounds[i], tabs:modes[i]==="incognito"?[]:list.map((id,j)=>({
                id:String(id), title:titles[i][j], url:urls[i][j], selected:current[i]===j+1
            }))
        })));
    }
    const windows=[];
    for (const w of a.windows()) {
        const row={name:get(()=>w.name()),bounds:get(()=>w.bounds(),null),tabs:[]};
        windows.push(row);
        if (driver === "safari") {
            const titles=w.tabs.name(), urls=w.tabs.url(), active=get(()=>w.currentTab.index(),0);
            // Safari does not expose durable tab IDs. Require the same window, index and URL.
            for(let j=0;j<urls.length;j++) {
                const id=String(w.id())+"/"+(j+1);
                if(!scan && id===want && urls[j]===guard && w.tabs[j].url()===guard)
                    return apply(w.tabs[j],()=>{w.currentTab=w.tabs[j]; w.index=1;});
                row.tabs.push({id,title:titles[j],url:urls[j],selected:active===j+1});
            }
        } else if (driver === "ghostty") {
            for(const t of w.tabs()) {
                const selected=t.selected(), active=get(()=>t.focusedTerminal.id());
                for (const x of t.terminals()) {
                    const id=String(x.id());
                    if(!scan && id===want) return apply(x,()=>a.focus(x));
                    row.tabs.push({id,title:get(()=>x.name()),cwd:get(()=>x.workingDirectory()),
                        tty:get(()=>x.tty()),pid:get(()=>x.pid(),0),selected:selected && (!active || active===id),
                        showing:selected});
                }
            }
        } else if(driver==="terminal") {
            for(const t of w.tabs()) {
                const id=t.tty(), processes=get(()=>t.processes(),[]);
                if(!scan && id===want) return apply(t,()=>{w.selectedTab=t; w.miniaturized=false; w.index=1;});
                row.tabs.push({id,tty:id,title:get(()=>t.customTitle()) || processes.slice(-1)[0] || id,
                    command:processes.slice(-1)[0] || "",selected:t.selected()});
            }
        } else if(driver==="iterm") {
            for(const t of w.tabs()) {
                const showing=t.id()===w.currentTab.id();
                for(const s of t.sessions()) {
                    const id=s.uniqueId();
                    if(!scan && id===want) return apply(s,()=>{s.select(); t.select();w.select();});
                    row.tabs.push({id,tty:s.tty(),title:s.name(),showing,selected:showing && t.currentSession.uniqueId()===id});
                }
            }
        }
    }
    if(!scan) throw Error("Gone");
    return JSON.stringify(windows);
}
