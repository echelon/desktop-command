// Exercise the actual background script with a fake Firefox API. No real tabs.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
const test = require("node:test");

test("Firefox adapter checks tab ownership, capture policy and navigation", async () => {
  const sent = [], calls = [];
  let handle, tick;
  const tab = {id:7,windowId:2,active:true,title:"Test",url:"https://example.org/",width:1800,height:1000};
  const event = {addListener() {}};
  const port = {
    postMessage: message => sent.push(message),
    onDisconnect: event,
    onMessage: {addListener: cb => handle = cb}
  };
  const browser = {
    runtime: {connectNative: () => port},
    windows: {
      onFocusChanged: event,
      getAll: async () => [{tabs:[tab]}, {incognito:true,tabs:[{id:90}]}],
      update: async id => calls.push(["window",id])
    },
    tabs: {
      onActivated:event, onCreated:event, onRemoved:event, onAttached:event, onMoved:event, onUpdated:event,
      get: async id => { assert.equal(id,7); return tab; },
      remove: async id => calls.push(["remove",id]),
      update: async id => calls.push(["focus",id]),
      captureTab: async (id,options) => {
        assert.ok(options.scale * tab.width <= 560);
        calls.push(["capture",id]);
        return "data:image/jpeg;base64,/9j/";
      }
    }
  };
  vm.runInNewContext(fs.readFileSync("firefox/background.js","utf8"),{
    crypto:{randomUUID:()=> "profile"},browser,setTimeout:()=>1,setInterval:cb=>tick=cb
  });
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(sent[0].windows.length,1);
  assert.equal(sent[0].windows[0].tabs[0].id,"7");
  await tick();
  assert.equal(calls.length,0);
  await handle({type:"policy",capture:true});
  await tick();
  assert.equal(sent.at(-1).type,"preview");
  await handle({op:"focus",sequence:1,id:"7",url:tab.url});
  await handle({op:"close",sequence:2,id:"7",url:"https://stale.invalid/"});
  assert.equal(sent.at(-2).ok,false);
  await handle({op:"close",sequence:3,id:"7",url:tab.url});
  assert.deepEqual(calls,[["capture",7],["focus",7],["window",2],["remove",7]]);
});
