// Scoping must be the same with few names (walked) and many (looked up).
function body(n) {
  let pad = '';
  for (let i = 0; i < n; i++) pad += `let p${i} = ${i}; `;
  return `${pad}
  var v = 1; let out = []; const c = 7; let x = 'outer';
  function f(a, x) { { let x = 'inner'; out.push(x, a); } out.push(x); return () => { x += '!'; return x + v; }; }
  out.push(f(1, 'arg')());
  { let x = 'block'; { out.push(x); let y = x; { let x = 'deep'; out.push(x, y); } } class c2 {} out.push(typeof c2); }
  out.push(typeof c2, typeof nothing, x);
  try { c = 8 } catch (e) { out.push(e.name) }
  try { (() => { c = 8 })() } catch (e) { out.push(e.name) }
  try { late; let late = 1 } catch (e) { out.push(e.name) }
  try { (() => later)(); } catch (e) { out.push(e.name) } let later = 2;
  for (let i = 0; i < 3; i++) { let q = i; out.push((() => q + i)()); }
  { function hoisted() { return 'h' } } out.push(hoisted());
  out.push((function me() { me = 1; return typeof me })());
  out.push((function (a = v, g = () => a) { var a = 5; return g() })());
  out.push((function () { return arguments.length + (() => arguments[0])() })(4, 5));
  with ({ x: 'with', p1: 'w1' }) { out.push(x, (() => x)()); let x2 = x; { let x = 'in with'; out.push(x, x2) } }
  out.push(eval('let ev = x; ev + v'), eval('var fresh = 3; fresh'), typeof fresh);
  try { throw 1 } catch (v) { var v = 2; out.push(v) } out.push(v);
  switch (1) { case 1: let x = 'switch'; out.push(x); default: out.push(x) }
  label: for (const x of ['of']) { for (const x of ['of2']) { out.push(x); continue label } }
  out.push(((x) => { { var w = x } { let w = 2 } return w })(9));
  return JSON.stringify(out)`;
}
const few = new Function(body(0))();
const all = [5, 26, 27, 28, 100, 900].map((n) => new Function(body(n))() === few);
// Without eval and with, which turn the table off for the whole function.
const plain = (n) => body(n).replace(/^  with.*$/m, '').replace(/^  out\.push\(eval.*$/m, '');
const one = new Function(plain(0))();
all.push(...[26, 27, 60, 900].map((n) => new Function(plain(n))() === one));
let redeclared = 0;
for (const n of [0, 27, 300]) for (const s of ['let x', 'var x', 'const x = 1', '{ var x }'])
  try { new Function(plain(n).replace("let x = 'outer';", `let x = 'outer'; ${s};`)) } catch (e) { redeclared += e.name === 'SyntaxError' }
console.log(JSON.stringify([all.every(Boolean), all.length, redeclared, few]));
