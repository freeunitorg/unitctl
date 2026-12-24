// unitctl web: draws the GET /status of one unitd.  Each application is a
// house and each of its processes a window, lit while the process is busy.
// unitctl sends a fresh /status as a server-sent event on /events; this page
// keeps the last KEEP of them for the charts.  Everything that comes from
// unitd goes through esc() or textContent before it reaches the page.
'use strict';
{
const $=i=>document.getElementById(i),esc=s=>String(s).replace(/[&<>"']/g,c=>'&#'+c.charCodeAt()+';');
const KEEP=300,WALL=['#b3322c','#2f7f86','#c77a1f','#6d5aa8','#4c7a3f','#8d4a63'];

const ruPl=(n,a,b,c)=>n%10==1&&n%100!=11?a:n%10>1&&n%10<5&&(n%100<12||n%100>14)?b:c;
const enPl=(n,a,b)=>n==1?a:b;
const L={
 en:{
  title:'FreeUnit windows',connecting:'Connecting…',
  live:(s,i)=>`Live: unitd at ${s}, every ${i} s`,
  failed:e=>`unitd does not answer: ${e}. The numbers below are old.`,
  lost:'Lost the connection to unitctl web. Trying again…',
  notStatus:'unitd answered with something that is not a FreeUnit /status.',
  noApps:'unitd answers. It has no applications yet.',
  more:n=>` ${n} more ${enPl(n,'application has','applications have')} a queue.`,
  stuck:(k,a)=>`${a.idle?`“${k}” has more requests than busy processes`:a.run?`All ${a.run} ${enPl(a.run,'process','processes')} of “${k}” are busy`:`“${k}” is starting`}: ${a.wait} ${enPl(a.wait,'request waits','requests wait')}.`,
  calm:(b,r)=>`No queues: ${b} of ${r} ${enPl(r,'process','processes')} busy.`,
  quiet:'Quiet: every process is idle.',
  noData:'no data',rps:'requests per second',active:'active connections',idle:'connections waiting for a request',total:'requests in total',lost_lines:'access log lines lost',
  caption:a=>`busy ${a.busy} of ${a.run}${a.boot?`, starting ${a.boot}`:''}${a.wait?`, waiting ${a.wait}`:''}`,
  aria:(k,a)=>`${k}: busy ${a.busy} of ${a.run}, waiting ${a.wait}`,
  none:'no processes',
  kBusy:'process busy',kIdle:'process idle',kBoot:'starting',kWait:'request waiting',
  rpsChart:'Requests per second, whole server',running:'processes running',activeReq:'active requests',
  ago:s=>`${s} s ago`,now:'now',sec:s=>`${s} s`,
  table:'The same numbers as a table',cols:['Application','Running','Busy','Idle','Starting','Active requests'],
  note:'Waiting requests are counted as active requests minus busy processes. That holds while a process has one thread; with several threads some of the “waiting” ones already run.',
  about:(v,s)=>`unitctl ${v} web. It reads only GET /status (and passes on GET /metrics) from ${s}; nothing here can change unitd.`},
 ru:{
  title:'Окна FreeUnit',connecting:'Подключение…',
  live:(s,i)=>`Живой сервер: unitd на ${s}, раз в ${i} с`,
  failed:e=>`unitd не отвечает: ${e}. Числа ниже старые.`,
  lost:'Связь с unitctl web потеряна, пробую снова…',
  notStatus:'unitd ответил не тем, что отдаёт /status FreeUnit.',
  noApps:'Сервер отвечает, приложений в нём пока нет.',
  more:n=>` Очередь ещё у ${n} ${ruPl(n,'приложения','приложений','приложений')}.`,
  stuck:(k,a)=>`${a.idle?`У «${k}» запросов больше, чем занятых процессов`:a.run?`У «${k}» заняты все процессы (${a.run})`:`«${k}» просыпается`}: ${ruPl(a.wait,'ждёт','ждут','ждут')} ${a.wait} ${ruPl(a.wait,'запрос','запроса','запросов')}.`,
  calm:(b,r)=>`Очередей нет: ${ruPl(b,'занят','занято','занято')} ${b} ${ruPl(b,'процесс','процесса','процессов')} из ${r}.`,
  quiet:'Тихо: все процессы свободны.',
  noData:'нет данных',rps:'запросов в секунду',active:'активных соединений',idle:'соединений ждут запроса',total:'запросов всего',lost_lines:'строк журнала потеряно',
  caption:a=>`занято ${a.busy} из ${a.run}${a.boot?`, запускается ${a.boot}`:''}${a.wait?`, ждут ${a.wait}`:''}`,
  aria:(k,a)=>`${k}: занято ${a.busy} из ${a.run}, ждут ${a.wait}`,
  none:'процессов нет',
  kBusy:'процесс занят',kIdle:'процесс свободен',kBoot:'запускается',kWait:'запрос ждёт',
  rpsChart:'Запросы в секунду, весь сервер',running:'процессов работает',activeReq:'активных запросов',
  ago:s=>`${s} с назад`,now:'сейчас',sec:s=>`${s} с`,
  table:'Те же числа таблицей',cols:['Приложение','Работает','Занято','Свободно','Запускается','Активных запросов'],
  note:'Ждущие запросы посчитаны так: активные запросы минус занятые процессы. Это верно, когда у процесса один поток. Если потоков несколько, часть «ждущих» на деле уже выполняется.',
  about:(v,s)=>`unitctl ${v} web. Читает только GET /status (и передаёт GET /metrics) с ${s}; отсюда ничего в unitd изменить нельзя.`}};
const lang=(navigator.languages||[navigator.language]).map(l=>String(l).slice(0,2)).find(l=>L[l])||'en',T=L[lang];
document.documentElement.lang=lang;
const fmt=n=>n.toLocaleString(lang);

// one sample: [seconds, accepted, active, idle, closed, requests, access log lines lost or null, {app:[running,starting,idle,active requests]}]
const num=v=>typeof v=='number'&&isFinite(v)?v:0;
const pack=(t,s)=>[t,num(s.connections.accepted),num(s.connections.active),num(s.connections.idle),num(s.connections.closed),num(s.requests&&s.requests.total),s.access_log?num(s.access_log.lost):null,
 Object.fromEntries(Object.entries(s.applications).map(([k,a])=>{const p=a.processes||{},r=a.requests||{};return[k,[num(p.running),num(p.starting),num(p.idle),num(r.active)]]}))];
let S=[],cur=0,t0=performance.now(),socket='';
const app=(s,k)=>{const a=Object.hasOwn(s[7],k)?s[7][k]:null;if(!a)return null;const busy=Math.max(0,a[0]-a[2]);return{run:a[0],boot:a[1],idle:a[0]-busy,busy,act:a[3],wait:Math.max(0,a[3]-busy)}};
// a counter that went down means the router restarted: there is no rate for that step
const rate=(i,n=1)=>{const j=Math.max(0,i-n);if(j===i)return null;const d=S[i][5]-S[j][5],t=S[i][0]-S[j][0];return d<0||t<=0?null:d/t};
const names=()=>{const o=[];for(const s of S)for(const k in s[7])if(!o.includes(k))o.push(k);return o};
const color=k=>WALL[names().indexOf(k)%WALL.length];

function house(k,a){
 const n=a.run+a.boot,cols=Math.max(3,Math.ceil(Math.sqrt(n*1.1))),rows=Math.max(1,Math.ceil(n/cols));
 const W=170,cw=(W-20)/cols,ch=Math.min(44,cw*1.12,150/rows),H=rows*ch+66,top=286-H,x0=65;
 let g='';
 for(let i=0;i<n;i++){const c=i%cols,r=Math.floor(i/cols),x=x0+10+c*cw+cw*.16,y=top+12+r*ch+ch*.1,w=cw*.68,h=ch*.76,st=i<a.busy?0:i<a.run?1:2;
  g+=`<rect ${st==2?'class="booting" stroke-dasharray="4 3"':''} x="${x}" y="${y}" width="${w}" height="${h}" rx="2" fill="${['#ffd257','#2f5d73','#ffffff55'][st]}" stroke="#fff" stroke-width="${cw>20?2:.7}"/>`;
  if(st<2&&cw>26)g+=`<path d="M${x+w/2} ${y}v${h}M${x} ${y+h/2}h${w}" stroke="#fff" stroke-width="1.5"/>`}
 if(!n)g=`<text x="150" y="${top+34}" text-anchor="middle" fill="#fff" font-size="15">${esc(T.none)}</text>`;
 const full=a.run&&!a.idle;
 let q='';const vis=Math.min(a.wait,12);
 for(let i=0;i<vis;i++){const x=246+(i%4)*14,y=286-Math.floor(i/4)*24;q+=`<path d="M${x-5} ${y}v-9q5-7 10 0v9z" fill="#e2574f"/><circle cx="${x}" cy="${y-15}" r="4" fill="#ffe3c9"/>`}
 if(a.wait>12)q+=`<text x="268" y="204" text-anchor="middle" fill="#fff" font-size="17" font-weight="700">+${a.wait-12}</text>`;
 return`<svg viewBox="0 0 300 290" role="img" aria-label="${esc(T.aria(k,a))}">
 ${full?`<g fill="#cfe5de"><circle cx="206" cy="${top-58}" r="6" opacity=".8"/><circle cx="213" cy="${top-72}" r="9" opacity=".5"/></g>`:''}
 <rect x="196" y="${top-46}" width="19" height="40" fill="#5b2f2a"/><rect x="193" y="${top-50}" width="25" height="7" rx="3" fill="#fff"/>
 <rect x="${x0}" y="${top}" width="${W}" height="${H}" fill="${color(k)}"/><rect x="${x0+W-14}" y="${top}" width="14" height="${H}" fill="#0002"/>
 <path d="M52 ${top+3}L150 ${top-52}L248 ${top+3}z" fill="#3b2a2a"/><path d="M46 ${top+4}Q50 ${top-6} 64 ${top-9}L150 ${top-60}L236 ${top-9}Q250 ${top-6} 254 ${top+4}Q240 ${top+9} 228 ${top}L150 ${top-42}L72 ${top}Q60 ${top+9} 46 ${top+4}z" fill="#fff"/>
 ${g}<path d="M137 286v-28q13-13 26 0v28z" fill="#3b2a2a"/><circle cx="158" cy="272" r="2" fill="#ffd257"/>${q}</svg>`}

function verdict(s){
 const A=Object.keys(s[7]).map(k=>[k,app(s,k)]),stuck=A.filter(([,a])=>a.wait).sort((x,y)=>y[1].wait-x[1].wait);
 if(!A.length)return T.noApps;
 if(stuck.length){const[k,a]=stuck[0],more=stuck.length-1;return T.stuck(k,a)+(more?T.more(more):'')}
 const b=A.reduce((x,[,a])=>x+a.busy,0),r=A.reduce((x,[,a])=>x+a.run,0);
 return b?T.calm(b,r):T.quiet}

function scene(){
 const s=S[cur],ks=Object.keys(s[7]),r=rate(cur,5);
 $('say').textContent=verdict(s);
 const N=[[r==null?T.noData:fmt(Math.round(r)),T.rps],[fmt(s[2]),T.active],[fmt(s[3]),T.idle],[fmt(s[5]),T.total]];
 if(s[6])N.push([fmt(s[6]),T.lost_lines]);
 $('nums').innerHTML=N.map(([v,l])=>`<div><dt>${esc(l)}</dt><dd>${esc(v)}</dd></div>`).join('');
 $('houses').innerHTML=ks.map(k=>{const a=app(s,k);return`<figure><figcaption><b>${esc(k)}</b>${esc(T.caption(a))}</figcaption>${house(k,a)}</figure>`}).join('')}

let charts=[];
function build(){
 const ks=names();
 charts=[{id:'c0',wide:1,title:T.rpsChart,h:170,series:[['#257de0',T.rps,i=>rate(i)]]},
  ...ks.map((k,n)=>({id:'c'+(n+1),title:k,h:150,series:[['#257de0',T.running,i=>app(S[i],k)?.run??null,1],['#f47230',T.activeReq,i=>app(S[i],k)?.act??null]]}))];
 $('charts').innerHTML=charts.map(c=>`<div class="${c.wide?'wide':''}"><h3>${esc(c.title)}</h3>${c.series.length>1?`<p>${c.series.map(([f,l])=>`<svg class="k" viewBox="0 0 14 3" aria-hidden="true"><rect width="14" height="3" fill="${f}"/></svg>${esc(l)}`).join(' &nbsp; ')}</p>`:''}<svg id="${c.id}" height="${c.h}" role="img" aria-label="${esc(c.title)}"></svg></div>`).join('');
 for(const c of charts){const e=$(c.id);
  e.onpointermove=v=>{const b=e.getBoundingClientRect(),i=Math.max(0,Math.min(S.length-1,Math.round((v.clientX-b.left-38)/(b.width-46)*(S.length-1)))),tip=$('tip');
   tip.textContent=T.sec(Math.round(S[i][0]-S[0][0]))+'\n'+c.series.map(([,l,f])=>{const y=f(i);return`${l}: ${y==null?T.noData:fmt(Math.round(y))}`}).join('\n');
   tip.hidden=false;tip.style.left=Math.min(v.clientX+14,innerWidth-tip.offsetWidth-8)+'px';tip.style.top=v.clientY-tip.offsetHeight-12+'px'};
  e.onpointerleave=()=>{$('tip').hidden=true}}}
let drawn='';
function draw(){
 const key=names().join('\n');if(key!==drawn){build();drawn=key}
 scene();
 for(const c of charts){const e=$(c.id),W=e.clientWidth,H=c.h,vals=c.series.map(([, ,f])=>S.map((_,i)=>f(i)));
  const m=Math.max(4,...vals.flat().filter(v=>v!=null)),p=10**Math.floor(Math.log10(m)),step=[.5,1,2,5].map(k=>k*p).find(k=>m/k<=4)||p*5,st=Math.max(1,step),top=Math.ceil(m/st)*st;
  const X=i=>38+i*(W-46)/Math.max(1,S.length-1),Y=v=>H-22-v*(H-32)/top;
  let o='';for(let v=0;v<=top;v+=st)o+=`<path d="M38 ${Y(v)}H${W-8}" stroke="#d5e0dd"/><text x="32" y="${Y(v)+4}" text-anchor="end" font-size="13" fill="#506462">${fmt(v)}</text>`;
  const span=S.at(-1)[0]-S[0][0];o+=`<text x="38" y="${H-3}" font-size="13" fill="#506462">${esc(T.ago(Math.round(span)))}</text><text x="${W-8}" y="${H-3}" text-anchor="end" font-size="13" fill="#506462">${esc(T.now)}</text>`;
  c.series.forEach(([f,,,stp],n)=>{let d='',pen=0;vals[n].forEach((v,i)=>{if(v==null){pen=0;return}d+=pen?(stp?`H${X(i).toFixed(1)}V${Y(v).toFixed(1)}`:`L${X(i).toFixed(1)} ${Y(v).toFixed(1)}`):`M${X(i).toFixed(1)} ${Y(v).toFixed(1)}`;pen=1});
   o+=`<path d="${d}" fill="none" stroke="${f}" stroke-width="2" stroke-linejoin="round"/>`});
  c.series.forEach(([f],n)=>{const v=vals[n][cur];if(v!=null)o+=`<circle cx="${X(cur)}" cy="${Y(v)}" r="4.5" fill="${f}" stroke="#f6faf9" stroke-width="2"/>`});
  e.innerHTML=o}
 const s=S[cur];$('tab').innerHTML='<tr>'+T.cols.map(c=>`<th>${esc(c)}`).join('')+'</tr>'+Object.keys(s[7]).map(k=>{const a=app(s,k);return`<tr><td>${esc(k)}<td>${a.run}<td>${a.busy}<td>${a.idle}<td>${a.boot}<td>${a.act}</tr>`}).join('')}

function mode(text,bad){const m=$('mode');m.textContent=text;m.classList.toggle('bad',!!bad)}

function start(){
 document.title=T.title;$('title').textContent=T.title;mode(T.connecting);
 for(const[id,k]of[['k-busy','kBusy'],['k-idle','kIdle'],['k-boot','kBoot'],['k-wait','kWait'],['t-table','table'],['note','note']])$(id).textContent=T[k];
 let interval=2;
 const show=s=>{
  if(!s||typeof s!='object'||!s.connections||!s.applications||typeof s.applications!='object'){mode(T.notStatus,1);return}
  S.push(pack((performance.now()-t0)/1000,s));if(S.length>KEEP)S.shift();cur=S.length-1;
  mode(T.live(socket||'…',interval));draw()};
 // EventSource reconnects by itself after a dropped stream, but gives up
 // for good after an answer that is not 200, such as the 503 unitctl sends
 // when too many pages are open: then try again after a while.
 const listen=()=>{const events=new EventSource('events');
 events.addEventListener('status',e=>{let s;try{s=JSON.parse(e.data)}catch{s=null}show(s)});
 events.addEventListener('failure',e=>{let f;try{f=JSON.parse(e.data).error}catch{f='?'}mode(T.failed(String(f)),1)});
 events.onerror=()=>{mode(T.lost,1);if(events.readyState===EventSource.CLOSED)setTimeout(listen,10000)}};
 // A public page, or one that unitd runs as its application, holds no
 // connection: it asks again after each answer, and not while it is hidden.
 const ask=async()=>{
  if(!document.hidden)try{const r=await fetch('status',{cache:'no-store'}),s=await r.json();
   if(r.ok)show(s);else mode(T.failed(String(s.error)),1)}catch{mode(T.lost,1)}
  setTimeout(ask,interval*1000)};
 fetch('about',{cache:'no-store'}).then(r=>r.json()).then(a=>{socket=String(a.socket);interval=a.interval;$('about').textContent=T.about(String(a.unitctl),socket);return a.stream!==false}).catch(()=>true).then(stream=>stream?listen():ask());
 let rw=0;new ResizeObserver(()=>{if(S.length&&rw!==innerWidth){rw=innerWidth;draw()}}).observe(document.body)}
start();
}
