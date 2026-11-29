/ One expression per line, each parsed on its own; compared with q 4.1 `parse` by tests/q_oracle.rs.
1+2
f x
a:1
f[a;b]
f[]
(a;b)
(1;)
x[1;]
f g h x
1 2+3
enlist 1
x in y
x f y
`a `b
f/[x;y]
@[f;x;:;y]
x .y
x -1
x-1
a(b)c
f'[x;y]
x+/y
$[a;b;c]
'[f;g]
-1
+/
a+:1
1+
(+)
x,'y
x,/:y
(f/)x
f\[x;y]
{x+y}/[1 2 3]
{x+y}[1;2]
{x+y}[1]2
f[x]y
f[x][y]
f[x]'[y]
a[b][c]d
(a b)c
a (b c) d
a:b:c
a[i]:v
a[i;j]:v
a[i]+:v
(a;b):(1;2)
x:(y:2)+z
(+/)x
(+/) x
+/[x]
x+/[y]
(1 2;3 4)
((1;2);(3;4))
f@g x
f . (x;y)
x@'y
x#/:y
(,/)x
,/[x]
raze each x
x {x+y}/ y
@[x;where y;:;z]
.[f;(x;y);{x}]
$[a;b;$[c;d;e]]
$[a;[b;c];d]
if[a;b;c]
do[3;x+:1]
while[x<3;x+:1]
'"err"
x:'y
`a`b!1 2
(`a`b!1 2)`a
d[`a]
d`a
t[`col]
f[;1]
f[1;]
f[;]
(;1)
1 2 3[1]
"abc"[0]
"abc" 0
`a`b`c 1
x[y;z][w]
f/:[x;y]
f\:[x;y]
f':[x]
f':x
x f':y
0:[x;y]
x 0: y
x!y
!x
x?y
x _ y
-x
#x
neg x
neg neg x
not null x
x=y
x<>y
x<=y
x>=y
a and b or c
a mod b
x xbar y
(x)y
(x;y)z
{[a;b]a+b}[1;2]
{x}'[x]
f:{[x]x+1}
.a.b:1
.a.b[c]:1
f[g[h[x]]]
f[g[x];h[y]]
((f g) h) x
f (g (h x))
x+y*z-w
(x+y)*z
x*(y+z)-w
x+y/z
x+/y,z
1 2 3+4 5 6*7
`a`b`c?`b
x?`b
(),x
(),/x
x,()
(1 2;`a`b;"ab")
[a;b]
x[;1;]
x[::]
x::1
::
(::)
f ::
x . y
x .z.p
.z.p x
.q.til 3
til 3
-3!x
-3! x
0N!x
x - 1
x -1 2
f -1
1 -1
(-1)
(- 1)
-:[x]
neg[x]
-[x;y]
x-[y]
x-'y
x-/:y
f each x
x f/ y
f/ x
(f/) x
(f/)[x;y]
f/:x
/ Composition: an argument or right operand that ends in a verb composes.
g f+
x+y+
f g h+
x in +
x,:+
g @+
x y+
f x:y+
neg x+
enlist f+
g x f/
g x each
(f g+;1)
f[g+]
g (+)
g (x+)
f:+/
a:b+
f::+
x f/
(-) x
2020.01.02 2043.05.12D12: 2061.04.30D10:23 2001.12.25D12:44:53.991
1 12:
1 2 12:
12:00 12:
12: 12:00
12:00 12:00:00:
2020.01.02 0D12:
2020.01.02 2020.01.02T12:
2020.01.02 2043.05.12D12:00
/ qSQL column and group names: q derives them from each expression and rejects a select where they clash
select avg price by price from t
select a+b by a from t
select 1 by 2 from t
select a, a by a1 from t
select price, avg price by price1 from t
select a by b, a+1 from t
select a1:a, a by a1 from t
select f[a;b] by b from t
select a b by b from t
select (a;b) by b from t
select a=b by b from t
select a*b+c by a from t
select x+a by x from t
select count i by x from t
select .z.p by p from t
select +[a;b] by a from t
select ([]a:b) by b from t
select a and b by a from t
select b+a by a from t
select a, a by b from t
select a+ by a from t
select a=b by a from t
select f[a;] by a from t
select a+i by i from t
select avg price by price1 from t
select a xor b by a from t
select a mod b by a from t
exec avg price by price from t
select f/ by f from t
select f/ by x from t
select a= by a from t
select a mod by a from t
select a mod by x from t
select a f/ by a from t
select 'b by b from t
select :a by a from t
select .b by b from t
select .b by x from t
select a .b by b from t
select +[a] by x from t
select +[a] by a from t
select +[a;b;c] by b from t
select a+[b] by x from t
select (+)[a;b] by a from t
select a(+)b by b from t
select a(+)b by x from t
select i:a by x from t
select i:a by i from t
select neg a+b by a from t
select ('[f;g]) a by a from t
select and[a] by x from t
select and[a] by and from t
select and[a;b] by a from t
/ A `\` straight after a token is the scan adverb, not a system command
x+\y
s:0+\x
x*\l
x,\y
x-\y
x f\y
{x+\y}
x+\[y]
x+\1
x+\`a
x+\:y
f\x
1\x
+\x
x \y
"s"\x
/ q reserves builtin names: assigning one is `'assign`; a select names one `x`
count:1
sums:0+\x
f:{sum:x}
count::1
count,:1
count+:1
if:1
from:1
by:1
.q.count:1
x.count:1
Count:1
count1:1
count[1]:2
(count;a):1 2
{[count] count}
`count set 1
count:
(count):1
select and[a] by and from t
select count by x from t
select avg by a from t
select if by if from t
select x.count by count from t
/ A `\` outside column 0 is the scan adverb, whatever precedes it
x+ \y
x+	\y
x+\\y
x+ \l f
x \l f
x,\:y
0D12:
0D12:30:45:
0D12:30:45.123456789:
2000.01.01D12:30:45:
2000.01.01T12:30:45.123:
12:30:45v:
12:30:45:v
a[1:]
12:30:45t:
12:30:45.123:
0D12:30:
0D1:
0D12:30:45.5:
2000.01.01T12:30:
12:30:45.12:
12:30u:
2000.01.01:
2000.01m:
1.5:
1b:
0Ng:
5p:
3:
2000.01.01 :
1 2:
