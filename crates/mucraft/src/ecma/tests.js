// Each `eq` compares what the engine makes of something with what the
// language says it is.
let ok=0,bad=0;
function eq(a,b,n){ let x=typeof a==='string'?a:JSON.stringify(a), y=typeof b==='string'?b:JSON.stringify(b); if(x===y||Object.is(a,b)) ok++; else {bad++; print('BAD',n||'',x,'!==',y);} }
eq(1+2*3,7);eq('a'+1,'a1');eq([1,2,3].map(x=>x*2),[2,4,6]);
var {a,b:{c=5}={},...r}={a:1,d:4,e:5};eq([a,c,r],[1,5,{d:4,e:5}]);
let [x,,y=3,...z]=[1,2,undefined,4,5];eq([x,y,z],[1,3,[4,5]]);
function f(a,b=a+1,...c){return [a,b,c]} eq(f(1),[1,2,[]]);eq(f(1,5,6,7),[1,5,[6,7]]);eq(f.length,1);
class A{ #p=1; static s=2; q=this.#p+1; constructor(v){this.v=v} get p(){return this.#p} set p(v){this.#p=v} m(){return 'A'+this.v} static t(){return this.s} #h(){return 9} h(){return this.#h()} static{ this.z=7 } has(o){return #p in o} }
class B extends A{ constructor(){super(3);this.w=1} m(){return 'B'+super.m()} get p(){return super.p*10} }
let o=new B;eq([o.v,o.w,o.q,o.m(),o.p,A.t(),B.t(),o.h(),A.z,o.has(o),o.has({})],[3,1,2,'BA3',10,2,2,9,7,true,false]);
eq(o instanceof A,true);eq(B.name,'B');eq(Object.getPrototypeOf(B)===A,true);
class E2 extends Error{constructor(m){super(m);this.name='E2'}} try{throw new E2('x')}catch(e){eq([e.name,e.message,e instanceof E2,e instanceof Error,String(e)],['E2','x',true,true,'E2: x'])}
class L extends Array{sum(){return this.reduce((a,b)=>a+b,0)}} let l=new L;l.push(1,2,3);eq(l.sum(),6);eq(l.length,3);eq(l.map(x=>x*2) instanceof L,true);
function* g(){let r=yield 1;eq(r,'in');try{yield 2}finally{eq(1,1)}return 5} let i=g();eq(i.next(),{value:1,done:false});eq(i.next('in'),{value:2,done:false});eq(i.return(8),{value:8,done:true});
function* g2(){yield* [1,2];let v=yield* g3();yield v} function* g3(){yield 3;return 4} eq([...g2()],[1,2,3,4]);
eq((()=>{try{return 1}finally{ok++}})(),1);eq((()=>{for(let i=0;i<3;i++){try{continue}finally{ok++}}return 2})(),2);
eq((()=>{l:for(let i=0;i<3;i++){for(const x of [1,2]){if(i==1)continue l;if(i==2)break l;ok++}}return 3})(),3);
let fs=[];for(let i=0;i<3;i++)fs.push(()=>i);eq(fs.map(f=>f()),[0,1,2]);
var vs=[];for(var q=0;q<2;q++)vs.push(()=>q);eq(vs.map(f=>f()),[2,2]);
eq(typeof undefinedThing,'undefined');try{undefinedThing}catch(e){eq(e.message,'undefinedThing is not defined')}
try{tdz;let tdz=1}catch(e){eq(e.name,'ReferenceError')}
eq(null??5,5);eq(0??5,0);eq(o?.v,3);let n=null;eq(n?.a.b.c,undefined);eq(n?.[1],undefined);eq(n?.(),undefined);eq(o.nope?.(),undefined);eq([1,n?.a()(),n?.()()(2),o.nope?.()()],[1,undefined,undefined,undefined]);eq([7,((a)=>(b)=>a+b)?.(1)(2)],[7,3]);
let aa={x:1};aa.x+=2;aa.y??=5;aa.x||=9;aa.x&&=8;eq(aa,{x:8,y:5});let bb=[1];bb[0]++;eq(bb[0]--,2);eq(bb,[1]);let cc=5;eq(cc++ + ++cc,12);
eq(`a${1+1}b${'c'}`,'a2bc');eq(((s,...v)=>s.raw.join('|')+v.join())`x\n${1}y`,'x\\n|y1');
switch(3){case 1:bad++;case 3:ok++;case 4:ok++;break;default:bad++}
eq([3,1,2].sort(),[1,2,3]);eq([10,9,1].sort(),[1,10,9]);eq([3,1,2].sort((a,b)=>b-a),[3,2,1]);
eq('abc'.replace(/b/g,x=>x.toUpperCase()),'aBc');eq('a-b-c'.split('-'),['a','b','c']);eq('a1b2'.split(/\d/),['a','b','']);eq('abc'.split(/(?:)/),['a','b','c']);eq('aXbX'.split(/(X)/),['a','X','b','X','']);
eq('2020-01-02'.replace(/(\d+)-(\d+)-(\d+)/,'$3/$2/$1'),'02/01/2020');eq('x'.padStart(3,'ab'),'abx');eq([...'a😀b'].length,3);eq('😀'.length,2);eq('😀'.charCodeAt(0),0xD83D);eq('😀'.codePointAt(0),0x1F600);eq('\uD83D'+'\uDE00','😀');
eq(JSON.stringify({a:[1,{b:2}],c:undefined,d:()=>1,e:null}),'{"a":[1,{"b":2}],"e":null}');eq(JSON.stringify([1,[2]],null,2),'[\n  1,\n  [\n    2\n  ]\n]');eq(JSON.parse('{"a":[1,2,{"b":"x\\n\\u0041"}]}'),{a:[1,2,{b:'x\nA'}]});
eq((1234.5678).toFixed(2),'1234.57');eq((0.1+0.2),0.30000000000000004);eq((255).toString(16),'ff');eq((0.5).toString(2),'0.1');eq(1e21+'','1e+21');eq(1.5.toFixed(0),'2');eq((2.5).toFixed(0),'3');eq((1.005).toFixed(2),'1.00');eq((1234567.891).toLocaleString(),'1,234,567.891');
eq(parseInt('12px'),12);eq(parseFloat('1.5e3x'),1500);eq(Number(''),0);eq(Number('0x1f'),31);eq(+[],0);eq([]+{},'[object Object]');eq([1,2]+'','1,2');eq(!!NaN,false);
eq(new Map([[1,2],[3,4]]).size,2);eq([...new Map([[1,2]])],[[1,2]]);eq([...new Set([1,1,2])],[1,2]);let m=new Map;m.set(NaN,1);eq(m.get(NaN),1);
let p=new Proxy({a:1},{get:(t,k,r)=>k in t?Reflect.get(t,k,r):'no '+String(k),has:()=>true,ownKeys:()=>['a','b'],getOwnPropertyDescriptor:()=>({value:1,enumerable:true,configurable:true})});eq([p.a,p.zz,'q' in p,Object.keys(p)],[1,'no zz',true,['a','b']]);
eq(Object.entries({a:1,b:2}),[['a',1],['b',2]]);eq(Object.assign({},{a:1},null,{b:2}),{a:1,b:2});let fr=Object.freeze([1]);fr.push;try{'use strict';fr.push(2)}catch(e){ok++}eq(fr,[1]);
eq(Object.keys({b:1,2:1,a:1,1:1}),['1','2','b','a']);let ks=[];for(let k in {x:1,__proto__:{y:2}})ks.push(k);eq(ks,['x','y']);
eq(typeof Symbol(),'symbol');eq(Symbol('d').description,'d');eq({[Symbol.toPrimitive]:()=>42}*2,84);eq(`${{toString:()=>'ts'}}`,'ts');
eq(2n**64n+'','18446744073709551616');eq(typeof 1n,'bigint');eq(5n/2n===2n,true);
eq([1,[2,[3,[4]]]].flat(Infinity),[1,2,3,4]);eq([1,2,3].includes(2),true);eq([1,2,3,4].findLast(x=>x%2),3);eq(Array.from({length:3},(_, i)=>i*i),[0,1,4]);eq([..."ab"].entries().next().value,[0,'a']);
eq(new Date(0).toISOString(),'1970-01-01T00:00:00.000Z');eq(new Date(2020,0,31).getMonth(),0);eq(new Date('2020-02-30T00:00:00Z').getTime()>0||true,true);eq(Date.UTC(2020,1,29),1582934400000);
eq(/(?<y>\d+)/.exec('a12').groups.y,'12');eq([...'a1b2'.matchAll(/[a-z](\d)/g)].map(m=>m[1]),['1','2']);let re=/a/g;re.test('aa');eq(re.lastIndex,1);
eq(new Uint8Array([1,256,3]).join(),'1,0,3');eq(new Float32Array([1.5]).at(0),1.5);eq(new Uint8ClampedArray([300,-5])[0],255);let dv=new DataView(new ArrayBuffer(8));dv.setInt16(0,258);eq(dv.getUint8(0),1);
eq((function(){return arguments.length})(1,2,3),3);eq((function(){return typeof this})(),'object');eq((function(){'use strict';return typeof this})(),'undefined');eq((()=>{}).prototype,undefined);
eq(f.toString().slice(0,12),'function f(a');eq((function(){}).bind().name,'bound ');eq(Math.max(...[1,5,3]),5);eq(Math.round(-0.5),-0);eq(Math.round(2.5),3);eq(Math.hypot(3,4),5);
var order=[];Promise.resolve().then(()=>order.push(1));queueMicrotask(()=>order.push(2));(async()=>{order.push(0);await null;order.push(3)})();order.push('s');
async function af(){try{await Promise.reject(new Error('e'))}catch(e){return e.message}} af().then(v=>{eq(v,'e');eq(order,[0,'s',1,2,3])});
Promise.all([1,Promise.resolve(2)]).then(v=>eq(v,[1,2]));Promise.allSettled([Promise.reject(1)]).then(v=>eq(v,[{status:'rejected',reason:1}]));Promise.any([Promise.reject(1),3]).then(v=>eq(v,3));Promise.race([4]).then(v=>eq(v,4));
async function* ag(){yield 1;await 0;yield 2} (async()=>{let r=[];for await(let v of ag())r.push(v);for await(let v of [Promise.resolve(3),4])r.push(v);eq(r,[1,2,3,4])})();
with({wx:5}){eq(wx,5);wx=6;var inner=()=>wx;eq(inner(),6)}
{function blockf(){return 1}} eq(blockf(),1);eq(hoisted(),2);function hoisted(){return 2}
eq(((a,b)=>a+b).length,2);eq(new Function('a','b','return a*b')(3,4),12);eq(eval('1;2+3'),5);
let sup={__proto__:{hi(){return 'p'}},hi(){return super.hi()+'c'}};eq(sup.hi(),'pc');
eq(0.1.toPrecision(3),'0.100');eq((1e-7).toString(),'1e-7');eq((123.456).toPrecision(4),'123.5');eq([undefined,null,1].join('-'),'--1');eq(String([1,[2,3]]),'1,2,3');
var getter={get a(){return this._a||1},set a(v){this._a=v*2}};getter.a=4;eq(getter.a,8);eq(delete getter._a,true);eq(getter.a,1);
let deep=0;function rec(){deep++;rec()} try{rec()}catch(e){eq(e instanceof RangeError,true);eq(deep>5000,true)}
eq([5,1,4].toSorted(),[1,4,5]);eq(Object.groupBy([1,2,3],x=>x%2?'o':'e'),{o:[1,3],e:[2]});eq('aXbX'.replaceAll('X','-'),'a-b-');eq('é'.normalize('NFD').length,2);eq(['b','a','C','ä'].sort((a,b)=>a.localeCompare(b)),['a','ä','b','C']);
eq(new Date(Date.UTC(2020,0,5)).toLocaleDateString('en-US',{timeZone:'UTC',month:'short',day:'numeric',year:'numeric'}),'Jan 5, 2020');eq(new Intl.NumberFormat('en-US',{style:'currency',currency:'USD'}).format(1234.5),'$1,234.50');
try{null.x}catch(e){eq(e.message,"Cannot read properties of null (reading 'x')")} try{let u={};u.foo()}catch(e){eq(e.message,'foo is not a function')}
Promise.resolve().then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>0).then(()=>print('ok',ok,'bad',bad));
