// unitctl panel: one server for its owner.  The first screen has a sentence
// and a few signals; everything else opens on demand.  Text from unitd, the
// configuration and the log reaches the page with textContent only.
'use strict';
{
const $=i=>document.getElementById(i);
const ruPl=(n,a,b,c)=>n%10==1&&n%100!=11?a:n%10>1&&n%10<5&&(n%100<12||n%100>14)?b:c,enPl=(n,a,b)=>n==1?a:b;
const L={
 en:{title:'FreeUnit server',here:'My server',project:'Project',connecting:'Connecting…',live:'Live',old:'Old numbers',lost:'No connection to unitctl. Trying again…',down:'The server does not answer',
  waits:(k,n)=>`“${k}”: ${n} ${enPl(n,'request waits','requests wait')}`,calm:'Everything is calm',look:'The server works, the log needs a look',cert:'The server works, a certificate ends soon',leak:'The server works, but the source of PHP files can be read',
  adviceN:n=>`${n} ${enPl(n,'piece of advice','pieces of advice')}`,advice:'Advice',level:{warning:'Important',advice:'Advice'},rules:{types:['Give out only known types of files','Now anyone can read the source of a PHP file. With a list of “types” the share refuses it, and the request goes on to the application.'],processes:['Let several processes work','With one process, visitors wait for each other. Take as many as fit into the memory.'],cache:['Let the browser keep files','With “response_headers” the browser keeps files and does not ask for them again.']},noApps:'The server works, it has no applications yet',
  apps:'Applications',busyOf:(b,r)=>`${b} of ${r} busy`,starts:n=>`${n} starting`,none:'no processes now',waiting:n=>`${n} waiting`,
  sLoad:(b,r)=>`${b} of ${r}`,sLoadNote:'processes busy',sLog0:'No new errors',sLog:n=>`${n} ${enPl(n,'error','errors')}`,sLogNote:'in the last hour of the log',sLogNone:'The log is not known',
  sCert:d=>d<0?'Expired':`${d} ${enPl(d,'day','days')}`,sCertNote:n=>`certificate ${n}`,
  locked:'You see only the load. For the configuration and the log, open the full address that unitctl printed in the terminal.',
  config:'Configuration',configShort:(l,r,a)=>`${l} ${enPl(l,'listener','listeners')}, ${r} ${enPl(r,'route','routes')}, ${a} ${enPl(a,'application','applications')}`,configNote:'Values that can hold passwords are shown as •••. To change more than the page allows, use “unitctl edit”.',parts:{listeners:'Listeners',routes:'Routes',upstreams:'Upstreams',settings:'Settings',access_log:'Access log'},
  log:'Log',logShort:(l,g)=>`${l} ${enPl(l,'line','lines')} in ${g} ${enPl(g,'group','groups')}`,logNote:(a,cut)=>`Like lines are counted together, from ${a}${cut?' (the file is longer, this is its end)':''}. Addresses, keys and query strings are cut out where their shape is known.`,isNew:'new',grew:'more than before',ago:(n,h)=>h?`${n}, ${h} in the last hour`:`${n}`,around:'5 minutes around the last one',lines:(n,all)=>n<all?`${n} of ${all} lines`:`${n} ${enPl(n,'line','lines')}`,output:'output',
  restart:'Restart',sure:'Restart now?',yes:'Yes, restart',no:'No',restarted:'Restarted.',restartNote:'Running requests are finished first.',
  procs:'Processes',max:'At most',spare:'Kept ready',idle:'Leave after, s',save:'Save',saved:'Saved.',undo:'Put the old value back',undone:'The old value is back.',nothing:'Nothing has changed.',badMax:'“At most” must be at least 1 and not less than “Kept ready”.',
  readOnly:x=>`This page only reads. Changes are switched on in the terminal: unitctl panel --allow ${x}`,work:'Working…',windows:'The same server as houses with windows',about:(v,s)=>`unitctl ${v}, server at ${s}`},
 ru:{title:'Сервер FreeUnit',here:'Мой сервер',project:'Проект',connecting:'Подключаюсь…',live:'На связи',old:'Числа старые',lost:'Нет связи с unitctl, пробую снова…',down:'Сервер не отвечает',
  waits:(k,n)=>`«${k}»: ${ruPl(n,'ждёт','ждут','ждут')} ${n} ${ruPl(n,'запрос','запроса','запросов')}`,calm:'Всё спокойно',look:'Сервер работает, но загляните в журнал',cert:'Сервер работает, но сертификат скоро кончится',leak:'Сервер работает, но исходный код PHP можно прочитать',
  adviceN:n=>`${n} ${ruPl(n,'совет','совета','советов')}`,advice:'Советы',level:{warning:'Важно',advice:'Совет'},rules:{types:['Отдавать только известные типы файлов','Сейчас любой может прочитать исходный код PHP-файла. Со списком «types» сервер такой файл не отдаст, и запрос уйдёт дальше, в приложение.'],processes:['Дать работать нескольким процессам','С одним процессом посетители ждут друг друга. Берите столько, сколько помещается в память.'],cache:['Разрешить браузеру хранить файлы','С «response_headers» браузер хранит файлы и не запрашивает их снова.']},noApps:'Сервер работает, приложений пока нет',
  apps:'Приложения',busyOf:(b,r)=>`занято ${b} из ${r}`,starts:n=>`запускается ${n}`,none:'сейчас процессов нет',waiting:n=>`ждут ${n}`,
  sLoad:(b,r)=>`${b} из ${r}`,sLoadNote:'процессов занято',sLog0:'Новых ошибок нет',sLog:n=>`${n} ${ruPl(n,'ошибка','ошибки','ошибок')}`,sLogNote:'за последний час в журнале',sLogNone:'Журнал не найден',
  sCert:d=>d<0?'Истёк':`${d} ${ruPl(d,'день','дня','дней')}`,sCertNote:n=>`сертификат ${n}`,
  locked:'Сейчас видна только нагрузка. Чтобы увидеть конфигурацию и журнал, откройте полный адрес, который unitctl напечатал в терминале.',
  config:'Конфигурация',configShort:(l,r,a)=>`${l} ${ruPl(l,'слушатель','слушателя','слушателей')}, ${r} ${ruPl(r,'маршрут','маршрута','маршрутов')}, ${a} ${ruPl(a,'приложение','приложения','приложений')}`,configNote:'Значения, в которых бывают пароли, показаны как •••. Чтобы изменить больше, чем разрешает страница, есть «unitctl edit».',parts:{listeners:'Слушатели',routes:'Маршруты',upstreams:'Группы серверов',settings:'Настройки',access_log:'Журнал запросов'},
  log:'Журнал',logShort:(l,g)=>`${l} ${ruPl(l,'строка','строки','строк')}, ${g} ${ruPl(g,'группа','группы','групп')}`,logNote:(a,cut)=>`Похожие строки посчитаны вместе, начиная с ${a}${cut?' (файл длиннее, это его конец)':''}. Адреса, ключи и параметры запросов вырезаны там, где их вид известен.`,isNew:'новое',grew:'чаще обычного',ago:(n,h)=>h?`${n}, за последний час ${h}`:`${n}`,around:'5 минут вокруг последней',lines:(n,all)=>n<all?`${n} из ${all} строк`:`${n} ${ruPl(n,'строка','строки','строк')}`,output:'вывод',
  restart:'Перезапустить',sure:'Перезапустить сейчас?',yes:'Да, перезапустить',no:'Нет',restarted:'Перезапущено.',restartNote:'Начатые запросы сначала завершатся.',
  procs:'Процессы',max:'Не больше',spare:'Держать наготове',idle:'Уходят через, с',save:'Сохранить',saved:'Сохранено.',undo:'Вернуть как было',undone:'Прежнее значение на месте.',nothing:'Ничего не изменилось.',badMax:'«Не больше» должно быть от 1 и не меньше, чем «Держать наготове».',
  readOnly:x=>`Страница только показывает. Изменения включаются в терминале: unitctl panel --allow ${x}`,work:'Выполняю…',windows:'Этот же сервер домиками с окнами',about:(v,s)=>`unitctl ${v}, сервер на ${s}`}};
const lang=(navigator.languages||[navigator.language]).map(l=>String(l).slice(0,2)).find(l=>L[l])||'en',T=L[lang];
document.documentElement.lang=lang;

const make=(tag,text,cls)=>{const e=document.createElement(tag);if(text!=null)e.textContent=String(text);if(cls)e.className=cls;return e};
// Writes only what differs, so that focus, selection and screen readers are left alone.
const set=(e,text)=>{if(e.textContent!==text)e.textContent=text};
const num=v=>typeof v=='number'&&isFinite(v)?v:0;

// The key comes after "#", which a browser sends to nobody.  It moves to
// the storage of this tab and out of the address and the history.
let key='';
{const m=location.hash.match(/^#key=([0-9a-f]{64})$/);
 try{if(m)sessionStorage.setItem('key',m[1]);key=sessionStorage.getItem('key')||''}catch{key=m?m[1]:''}
 if(m)history.replaceState(null,'',location.pathname)}

async function api(path,body){
 const r=await fetch('api/'+path,{method:body?'POST':'GET',cache:'no-store',headers:{'X-Panel-Key':key},body:body&&JSON.stringify(body)});
 const j=await r.json().catch(()=>({}));
 if(!r.ok)throw Object.assign(new Error(j.error||r.status),{status:r.status});
 return j}

let about={panel:{allow:[]}},status=null,config=null,advice=[],certs=[],log=null,logError='',failed='';

function apps(){
 if(!status)return[];
 return Object.entries(status.applications).map(([name,a])=>{const p=a.processes||{},run=num(p.running),busy=Math.max(0,run-num(p.idle)),act=num((a.requests||{}).active);
  return{name,run,busy,boot:num(p.starting),wait:Math.max(0,act-busy)}})}

const SHAPE={good:'M3 9l4 4 8-9',bad:'M9 2v8M9 14v2',wait:'M9 3v6l4 3',none:'M3 9h12'},SVG='http://www.w3.org/2000/svg';
function reveal(id){const e=$(id);if(!e)return;const d=e.querySelector('details')||e;if(d.tagName=='DETAILS')d.open=true;e.scrollIntoView();(d.querySelector('summary')||e).focus({preventScroll:true})}
function signal(state,value,note,part){
 const li=make('li'),a=make('a'),svg=document.createElementNS(SVG,'svg'),path=document.createElementNS(SVG,'path');
 path.setAttribute('d',SHAPE[state]);svg.setAttribute('viewBox','0 0 18 18');svg.setAttribute('aria-hidden','true');svg.append(path);
 a.href='#'+part;a.className=state;a.append(svg,make('b',value),' ',make('span',note));li.append(a);return li}
$('signals').onclick=e=>{const a=e.target.closest('a');if(a){e.preventDefault();reveal(a.hash.slice(1))}};

const daysLeft=c=>{const t=Date.parse(c.until);return isNaN(t)?null:Math.floor((t-Date.now())/864e5)};
function first(){
 const A=apps(),run=A.reduce((s,a)=>s+a.run,0),busy=A.reduce((s,a)=>s+a.busy,0),queue=A.filter(a=>a.wait).sort((a,b)=>b.wait-a.wait)[0];
 const errors=log?log.groups.filter(g=>g.bad).reduce((s,g)=>s+g.recent,0):0;
 const cert=certs.map(c=>({name:c.name,days:daysLeft(c)})).filter(c=>c.days!=null).sort((a,b)=>a.days-b.days)[0];
 const certBad=cert&&cert.days<15;
 set($('verdict'),failed?T.down:!status?T.connecting:queue?T.waits(queue.name,queue.wait):advice.some(a=>a.level=='warning')?T.leak:errors?T.look:certBad?T.cert:A.length?T.calm:T.noApps);
 const S=[];
 if(status&&A.length)S.push(signal(failed?'none':queue?'wait':'good',T.sLoad(busy,run),T.sLoadNote,'apps'));
 if(log)S.push(signal(errors?'bad':'good',errors?T.sLog(errors):T.sLog0,T.sLogNote,'log'));
 else if(logError)S.push(signal('none',T.sLogNone,logError,'log'));
 if(cert)S.push(signal(certBad?'bad':'good',T.sCert(cert.days),T.sCertNote(cert.name),'config'));
 const ul=$('signals');
 S.forEach((li,i)=>{const old=ul.children[i];if(!old)ul.append(li);else if(!old.isEqualNode(li)){const had=old.contains(document.activeElement);old.replaceWith(li);if(had)li.firstChild.focus()}});
 while(ul.children.length>S.length)ul.lastChild.remove()}

const rows=new Map();
function drawApps(){
 const A=apps(),box=$('apps');
 for(const[name,r]of rows)if(!A.some(a=>a.name===name)){r.box.remove();rows.delete(name)}
 for(const a of A){
  let r=rows.get(a.name);
  if(!r){const d=make('details',null,'app'),s=make('summary'),b=make('b',a.name),kind=make('small'),cells=make('span',null,'cells'),say=make('span'),open=make('div',null,'open');
   cells.setAttribute('aria-hidden','true');b.append(kind);s.append(b,cells,say);d.append(s,open);box.append(d);
   r={box:d,kind,cells,say,open,name:a.name};rows.set(a.name,r);
   d.ontoggle=()=>{if(d.open&&!open.firstChild)fillApp(r)}}
  const conf=config&&config.applications&&config.applications[a.name];set(r.kind,conf&&typeof conf.type=='string'?conf.type:'');
  set(r.say,[a.run?T.busyOf(a.busy,a.run):a.boot?'':T.none,a.boot?T.starts(a.boot):'',a.wait?T.waiting(a.wait):''].filter(Boolean).join(', '));
  const n=Math.min(60,a.run+a.boot),want=[...Array(n)].map((_,i)=>i<a.busy?'busy':i<a.run?'':'boot');
  while(r.cells.children.length>n)r.cells.lastChild.remove();while(r.cells.children.length<n)r.cells.append(make('i'));
  want.forEach((c,i)=>{if(r.cells.children[i].className!==c)r.cells.children[i].className=c})}}

function button(text,cls,run){const b=make('button',text,cls);b.type='button';b.onclick=run;return b}
function fillApp(r){
 const box=r.open;box.textContent='';
 const conf=config&&config.applications&&config.applications[r.name];
 if(!conf){box.append(make('p',T.locked));return}
 const allow=about.panel.allow,can=x=>allow.includes(x),said=make('p',null,'result');said.setAttribute('role','status');
 const act=async(path,body,done)=>{for(const b of box.querySelectorAll('button'))b.disabled=true;said.textContent=T.work;
  try{const j=await api(path,body);said.textContent=done;return j}catch(e){said.textContent=e.message;return null}finally{for(const b of box.querySelectorAll('button'))b.disabled=false}};
 if(can('restart')){
  const row=make('div',null,'row'),ask=()=>{const no=button(T.no,'',calm);row.replaceChildren(make('span',T.sure),button(T.yes,'go',async()=>{await act('restart',{app:r.name},T.restarted);calm()}),no);no.focus()},
   calm=()=>{const had=row.contains(document.activeElement),b=button(T.restart,'',ask);row.replaceChildren(b,make('span',T.restartNote));if(had)b.focus()};
  row.replaceChildren(button(T.restart,'',ask),make('span',T.restartNote));box.append(row)}
 const now=conf.processes===undefined?null:conf.processes,obj=now&&typeof now=='object'?now:{max:now??1,spare:now??1};
 box.append(make('h3',T.procs));
 if(can('processes')){
  const form=make('form'),field=(label,value)=>{const l=make('label',label),i=make('input');i.type='number';i.min=0;i.inputMode='numeric';i.value=value??'';l.append(i);form.append(l);return i};
  const max=field(T.max,obj.max??1),spare=field(T.spare,obj.spare??0),idle=field(T.idle,obj.idle_timeout),go=make('button',T.save,'go');form.append(go);
  form.noValidate=true;form.onsubmit=async e=>{e.preventDefault();
   const m=max.value,s=spare.value,i=idle.value;
   if(![m,s].every(v=>/^\d{1,6}$/.test(v))||i&&!/^\d{1,6}$/.test(i)||+m<1||+m<+s){said.textContent=T.badMax;max.focus();return}
   // Keep the short form, a number, while it says the same.
   const next=+m===+s&&!i?+m:{max:+m,spare:+s,...(i?{idle_timeout:+i}:{})};
   if(JSON.stringify(next)===JSON.stringify(now??1)||typeof now=='object'&&now&&obj.max===+m&&obj.spare===+s&&(obj.idle_timeout??'')==i){said.textContent=T.nothing;return}
   if(!await act('processes',{app:r.name,was:now,processes:next},T.saved))return;
   await loadConfig();const undo=button(T.undo,'',async()=>{if(await act('processes',{app:r.name,was:next,processes:now},T.undone)){await loadConfig();again(T.undone)}});
   again(T.saved,undo)};
  box.append(form)}
 else box.append(make('p',Object.entries({[T.max]:obj.max??1,[T.spare]:obj.spare??0,...(obj.idle_timeout!=null?{[T.idle]:obj.idle_timeout}:{})}).map(([k,v])=>`${k}: ${v}`).join(' · ')));
 const again=(text,extra)=>{fillApp(r);const p=r.open.querySelector('.result');if(extra){p.after(extra);extra.focus()}setTimeout(()=>{p.textContent=text},50)};
 box.append(said);
 const off=['restart','processes'].filter(x=>!can(x));if(off.length)box.append(make('p',T.readOnly(off.join(','))));
 box.append(make('h3',T.config),json(conf))}

function json(value){const p=make('pre',JSON.stringify(value,null,2));p.tabIndex=0;return p}

async function loadConfig(){
 const j=await api('config');config=j.config||{};
 // A configuration the rules cannot read gives no advice.
 try{advice=ADVISE(config).filter(a=>Object.hasOwn(T.rules,a.rule))}catch{advice=[]}
 certs=Array.isArray(j.certificates)?j.certificates:[];
 const size=v=>v&&typeof v=='object'?Object.keys(v).length:0,routes=Array.isArray(config.routes)?config.routes.length:Object.values(config.routes||{}).reduce((s,r)=>s+size(r),0);
 $('config').hidden=false;set($('config-short'),T.configShort(size(config.listeners),routes,size(config.applications))+(advice.length?', '+T.adviceN(advice.length):''));
 const box=$('config-body');box.replaceChildren(make('p',T.configNote));
 if(advice.length){box.append(make('h3',T.advice));const ul=make('ul',null,'advice');
  for(const a of advice){const li=make('li'),[title,why]=T.rules[a.rule];li.append(make('b',`${T.level[a.level]}: ${title}`,a.level=='warning'?'worse':''),make('code',a.path),make('span',why));ul.append(li)}
  box.append(ul)}
 for(const k of Object.keys(config))if(k!='applications'&&size(config[k])+(typeof config[k]=='string')){box.append(make('h3',Object.hasOwn(T.parts,k)?T.parts[k]:k),json(config[k]))}
 first();drawApps()}

const clock=t=>t.replace('T',' ');
async function loadLog(){
 try{log=await api('log');logError=''}catch(e){if(e.status==401)throw e;log=null;logError=e.message}
 $('log').hidden=false;first();
 set($('log-short'),log?T.logShort(log.lines,log.total):logError);
 // While the owner reads the log, it stays as it is.
 if($('log').open&&$('log-body').firstChild)return;
 const box=$('log-body');box.textContent='';if(!log)return;
 box.append(make('p',T.logNote(clock(log.from),log.cut)));
 for(const g of log.groups){
  const d=make('details',null,'group'),s=make('summary'),text=make('span',g.pattern),n=make('span',T.ago(g.count,g.recent),'n'),open=make('div',null,'open');
  if(g.change!='same')text.append(make('small',g.change=='new'?T.isNew:T.grew,g.bad?'worse':''));
  s.append(make('span',g.level=='output'?T.output:g.level,g.bad?'worse':''),text,n);
  d.append(s,open);box.append(d);
  d.ontoggle=()=>{if(!d.open||open.firstChild)return;
   const pre=make('pre',g.examples.map(x=>`${clock(x.time)}  ${x.text}`).join('\n'));pre.tabIndex=0;
   const more=button(T.around,'',async()=>{more.disabled=true;try{const j=await api(`log/piece?at=${g.last}&minutes=5`),p=make('pre',j.lines.map(x=>`${clock(x.time)}  [${x.level}]  ${x.text}`).join('\n'));p.tabIndex=0;more.replaceWith(make('p',T.lines(j.lines.length,j.total)),p);p.focus()}catch(e){more.disabled=false;more.after(make('p',e.message))}});
   open.append(pre,more)}}}

function lock(){key='';try{sessionStorage.removeItem('key')}catch{}config=log=null;advice=[];certs=[];logError='';$('config').hidden=$('log').hidden=true;$('locked').hidden=false;set($('locked'),T.locked);first();
 for(const r of rows.values()){r.open.textContent='';r.box.open=false}drawApps()}
async function load(){if(!key)return lock();
 try{await loadConfig();await loadLog()}catch(e){if(e.status==401)lock()}}

function live(text,stale){const e=$('live');set(e,text);e.classList.toggle('stale',!!stale)}
async function start(){
 document.title=T.title;
 for(const[id,t]of[['here',T.here],['t-apps',T.apps],['t-config',T.config],['t-log',T.log],['windows',T.windows]])$(id).textContent=t;
 live(T.connecting);first();
 try{about=await(await fetch('about',{cache:'no-store'})).json();$('about').textContent=T.about(about.unitctl,about.socket);
  const p=about.panel.project;if(p){const a=$('project');a.textContent=T.project;a.href=p.url||`http://${location.hostname}:${p.port}/`;a.hidden=false}}catch{}
 const listen=()=>{const events=new EventSource('events');
  events.addEventListener('status',e=>{let s;try{s=JSON.parse(e.data)}catch{s=null}
   if(!s||!s.applications||typeof s.applications!='object')return;status=s;failed='';live(T.live);first();drawApps()});
  events.addEventListener('failure',()=>{failed='1';live(T.old,1);first()});
  events.onerror=()=>{live(T.lost,1);if(events.readyState===EventSource.CLOSED)setTimeout(listen,10000)}};
 listen();await load();
 setInterval(()=>{if(key&&!document.hidden)loadLog().catch(e=>{if(e.status==401)lock()})},60000)}
start();
}
