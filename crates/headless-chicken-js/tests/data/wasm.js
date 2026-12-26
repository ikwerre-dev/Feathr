// Every number instruction over difficult values, memory accesses at the edges
// and control flow. tests.rs compares a sum of the lines with the one V8 gives.
function wasmOps(out){
 const leb=(n)=>{const o=[];n=BigInt(n);for(;;){let b=Number(n&127n);n>>=7n;if((n===0n&&!(b&64))||(n===-1n&&(b&64))){o.push(b);return o}o.push(b|128)}};
 const u=(n)=>{const o=[];do{let b=n&127;n>>>=7;o.push(n?b|128:b)}while(n);return o};
 const sec=(id,b)=>[id,...u(b.length),...b];const vec=(l)=>[...u(l.length),...l.flat()];
 const T={i:0x7f,I:0x7e,f:0x7d,d:0x7c};
 const mod=(funcs,mem)=>new Uint8Array([0,97,115,109,1,0,0,0,...sec(1,vec(funcs.map(([p,r])=>[0x60,...vec([...p].map(c=>[T[c]])),...vec([...r].map(c=>[T[c]]))]))),...sec(3,vec(funcs.map((_,i)=>u(i)))),...(mem?sec(5,[1,1,1,3]):[]),...sec(7,vec(funcs.map((f,i)=>[...vec([...('f'+i)].map(c=>[c.charCodeAt()])),0,...u(i)]))),...sec(10,vec(funcs.map(([,,b,l=[]])=>{const c=[...vec(l.map(([n,t])=>[...u(n),T[t]])),...b,0x0b];return[...u(c.length),...c]})))]);
 const V={i:[0,1,-1,2,31,32,33,-2147483648,2147483647,0x55555555,-559038737,255,128,65535,32768,7,-7],
  I:[0n,1n,-1n,2n,63n,64n,65n,-(2n**63n),2n**63n-1n,0x5555555555555555n,-0x123456789abcdefn,255n,128n,0x80000000n,0xffffffffn,9007199254740993n,-9007199254740993n,16777217n*2n**30n+1n],
  d:[0,-0,1,-1,.5,-.5,1.5,2.5,-2.5,.1,1e10,-1e10,2147483647.9,-2147483648.9,4294967295.9,4294967296,1e19,-1e19,9.3e18,1.8e19,NaN,Infinity,-Infinity,5e-324,1.7976931348623157e308,4503599627370497.5,-.9],};
 V.f=V.d.map(Math.fround);
 const ops=[];const add=(from,to,p,r)=>{for(let c=from;c<=to;c++)ops.push([p,r,c])};
 add(0x45,0x45,'i','i');add(0x46,0x4f,'ii','i');add(0x50,0x50,'I','i');add(0x51,0x5a,'II','i');add(0x5b,0x60,'ff','i');add(0x61,0x66,'dd','i');
 add(0x67,0x69,'i','i');add(0x6a,0x78,'ii','i');add(0x79,0x7b,'I','I');add(0x7c,0x8a,'II','I');add(0x8b,0x91,'f','f');add(0x92,0x98,'ff','f');add(0x99,0x9f,'d','d');add(0xa0,0xa6,'dd','d');
 add(0xa7,0xa7,'I','i');add(0xa8,0xa9,'f','i');add(0xaa,0xab,'d','i');add(0xac,0xad,'i','I');add(0xae,0xaf,'f','I');add(0xb0,0xb1,'d','I');add(0xb2,0xb3,'i','f');add(0xb4,0xb5,'I','f');add(0xb6,0xb6,'d','f');add(0xb7,0xb8,'i','d');add(0xb9,0xba,'I','d');add(0xbb,0xbb,'f','d');
 add(0xbc,0xbc,'f','i');add(0xbd,0xbd,'d','I');add(0xbe,0xbe,'i','f');add(0xbf,0xbf,'I','d');add(0xc0,0xc1,'i','i');add(0xc2,0xc4,'I','I');
 const sat=['fi','fi','di','di','fI','fI','dI','dI'].map(([p,r],i)=>[p,r,[0xfc,i]]);
 const all=[...ops,...sat].map(([p,r,c])=>[p,r,[...[...p].flatMap((_,i)=>[0x20,i]),...[].concat(c)]]);
 const show=(v)=>typeof v==='bigint'?v+'n':Object.is(v,-0)?'-0':Array.isArray(v)?v.map(show).join('|'):String(v);
 const run=(f,...a)=>{try{return show(f(...a))}catch(e){return e instanceof RangeError&&/stack/i.test(e.message)?'stack':e.constructor.name+(e instanceof WebAssembly.RuntimeError)}};
 const inst=new WebAssembly.Instance(new WebAssembly.Module(mod(all)));
 all.forEach(([p,r,c],i)=>{const f=inst.exports['f'+i];const res=[];for(const a of V[p[0]])if(p.length>1)for(const b of V[p[1]])res.push(run(f,a,b));else res.push(run(f,a));out('op '+c.slice(p.length*2).map(x=>x.toString(16))+' '+res.join(' '))});
 // memory
 const M=[];const mem=(p,r,b)=>M.push([p,r,b]);
 for(const [c,r] of [[0x28,'i'],[0x29,'I'],[0x2a,'f'],[0x2b,'d'],[0x2c,'i'],[0x2d,'i'],[0x2e,'i'],[0x2f,'i'],[0x30,'I'],[0x31,'I'],[0x32,'I'],[0x33,'I'],[0x34,'I'],[0x35,'I']])mem('i',r,[0x20,0,c,0,3]);
 for(const [c,t] of [[0x36,'i'],[0x37,'I'],[0x38,'f'],[0x39,'d'],[0x3a,'i'],[0x3b,'i'],[0x3c,'I'],[0x3d,'I'],[0x3e,'I']])mem('i'+t,'',[0x20,0,0x20,1,c,0,1]);
 mem('','i',[0x3f,0]);mem('i','i',[0x20,0,0x40,0]);
 mem('iii','',[0x20,0,0x20,1,0x20,2,0xfc,11,0]);mem('iii','',[0x20,0,0x20,1,0x20,2,0xfc,10,0,0]);
 const m=new WebAssembly.Instance(new WebAssembly.Module(mod(M,true))).exports;
 for(let i=14;i<23;i++)for(const v of V[M[i][0][1]])for(const at of [0,5,65534,-1]){out('st '+i+' '+run(m['f'+i],at,v)+' '+Array.from({length:14},(_,k)=>run(m['f'+k],at)).join(' '))}
 out('mem '+[run(m.f23),run(m.f24,1),run(m.f24,5),run(m.f23),run(m.f0,131060),run(m.f25,10,7,20),run(m.f26,15,8,30),run(m.f0,12),run(m.f0,40),run(m.f25,131070,1,5),run(m.f26,-1,0,1),run(m.f26,131072,0,0)].join(' '));
 // control flow
 const C=[];const c=(...f)=>C.push(f);
 // 0 fac
 c('I','I',[0x20,0,0x50,0x04,0x7e,0x42,1,0x05,0x20,0,0x20,0,0x42,1,0x7d,0x10,0,0x7e,0x0b]);
 // 1 loop sum with br_if, locals swap (stack holds old local)
 c('i','i',[0x03,0x40,0x20,1,0x20,0,0x6a,0x21,1,0x20,0,0x41,1,0x6b,0x22,0,0x0d,0,0x0b,0x20,1],[[1,'i']]);
 // 2 swap: local.get0 local.get1 local.set0 local.set1 -> 0*10+1
 c('ii','i',[0x20,0,0x20,1,0x21,0,0x21,1,0x20,0,0x41,10,0x6c,0x20,1,0x6a]);
 // 3 br_table
 c('i','i',[0x02,0x40,0x02,0x40,0x02,0x40,0x02,0x40,0x20,0,0x0e,3,0,1,2,3,0x0b,0x41,11,0x0f,0x0b,0x41,22,0x0f,0x0b,0x41,33,0x0f,0x0b,0x41,...leb(44)]);
 // 4 multi value
 c('iI','Ii',[0x20,1,0x20,0]);
 // 5 calls 4 with values below on the stack
 c('i','i',[0x20,0,0x20,0,0x42,5,0x10,4,0x1a,0xa7,0x6a,0x41,3,0x6c]);
 // 6 block with a value and br with extra stack
 c('i','i',[0x02,0x7f,0x41,1,0x41,2,0x41,7,0x20,0,0x0d,0,0x1a,0x6a,0x0b,0x41,...leb(100),0x6a]);
 // 7 dead code after br, unreachable
 c('i','i',[0x02,0x7f,0x41,5,0x0c,0,0x04,0x40,0x05,0x0b,0x02,0x40,0x0b,0x0b,0x20,0,0x04,0x40,0x00,0x0b]);
 // 8 infinite recursion
 c('','',[0x10,8]);
 // 9 select, nested ifs with else and no result
 c('ii','i',[0x20,0,0x20,1,0x20,0,0x20,1,0x48,0x1b,0x20,0,0x04,0x7f,0x41,...leb(1000),0x05,0x20,1,0x04,0x7f,0x41,...leb(2000),0x05,0x41,...leb(3000),0x0b,0x0b,0x6a]);
 // 10 loop with a param
 c('i','i',[0x20,0,0x03,1,0x41,1,0x6b,0x22,0,0x20,0,0x0d,0,0x0b]);
 let x;try{x=new WebAssembly.Instance(new WebAssembly.Module(mod(C))).exports}catch(e){out('control '+e.message);C.pop();C[10]=['i','i',[0x20,0]];x=new WebAssembly.Instance(new WebAssembly.Module(mod(C))).exports}
 out('ctl '+[run(x.f0,20n),run(x.f0,25n),run(x.f1,10),run(x.f2,3,4),...[0,1,2,3,-1,99].map(v=>run(x.f3,v)),run(x.f4,1,2n),run(x.f5,9),run(x.f6,0),run(x.f6,1),run(x.f7,0),run(x.f7,1),run(x.f8),...[[0,0],[1,2],[5,2],[0,3]].map(a=>run(x.f9,...a)),run(x.f0,1),run(x.f1,'5'),run(x.f10,5),x.f0.name,x.f0.length].join(' '));
 out('valid '+[WebAssembly.validate(mod(C)),WebAssembly.validate(new Uint8Array([0,97,115,109,2,0,0,0])),WebAssembly.validate(new Uint8Array(3))].join());
}

