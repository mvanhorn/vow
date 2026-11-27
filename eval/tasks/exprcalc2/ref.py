import sys
class E(Exception):pass
class Z(Exception):pass
class N(Exception):pass
class U(Exception):
    def __init__(s,n): s.n=n
env={}
def lex(s):
    toks=[];i=0
    while i<len(s):
        c=s[i]
        if c.isspace(): i+=1;continue
        if c.isdigit():
            j=i
            while j<len(s) and s[j].isdigit(): j+=1
            toks.append(('n',int(s[i:j])));i=j;continue
        if c.isalpha() or c=='_':
            j=i
            while j<len(s) and (s[j].isalpha() or s[j]=='_') and s[j].isascii(): j+=1
            toks.append(('id',s[i:j]));i=j;continue
        if c in '+-*/%^()=': toks.append(('op',c));i+=1;continue
        raise E()
    return toks
def parse(toks):
    # build AST first so syntax errors take priority
    p=[0]
    def peek(): return toks[p[0]] if p[0]<len(toks) else None
    def nxt(): t=peek();p[0]+=1;return t
    def isop(t,o): return t is not None and t==('op',o)
    def expr():
        v=term()
        while isop(peek(),'+') or isop(peek(),'-'):
            o=nxt()[1];v=(o,v,term())
        return v
    def term():
        v=unary()
        while peek() and peek()[0]=='op' and peek()[1] in '*/%':
            o=nxt()[1];v=(o,v,unary())
        return v
    def unary():
        if isop(peek(),'-'): nxt();return ('neg',unary())
        return power()
    def power():
        b=atom()
        if isop(peek(),'^'): nxt();return ('^',b,unary_pow())
        return b
    def unary_pow():
        if isop(peek(),'-'): nxt();return ('neg',unary_pow())
        return power()
    def atom():
        t=nxt()
        if t is None: raise E()
        if t[0]=='n': return ('lit',t[1])
        if t[0]=='id':
            if t[1]=='let': raise E()
            return ('var',t[1])
        if t==('op','('):
            v=expr()
            if nxt()!=('op',')'): raise E()
            return v
        raise E()
    v=expr()
    if p[0]!=len(toks): raise E()
    return v
def ev(a):
    k=a[0]
    if k=='lit': return a[1]
    if k=='var':
        if a[1] not in env: raise U(a[1])
        return env[a[1]]
    if k=='neg': return -ev(a[1])
    l=ev(a[1]);r=ev(a[2])
    if k=='+': return l+r
    if k=='-': return l-r
    if k=='*': return l*r
    if k in '/%':
        if r==0: raise Z()
        q=abs(l)//abs(r);q=q if (l>=0)==(r>=0) else -q
        return q if k=='/' else l-q*r
    if k=='^':
        if r<0: raise N()
        return l**r
for line in sys.stdin.read().split('\n'):
    if not line.strip(): continue
    try:
        t=lex(line)
        name=None
        if len(t)>=1 and t[0]==('id','let'):
            if len(t)<3 or t[1][0]!='id' or t[1][1]=='let' or t[2]!=('op','='): raise E()
            name=t[1][1];t=t[3:]
        ast=parse(t)
        v=ev(ast)
        if name: env[name]=v
        else: print(v)
    except E: print('error: syntax')
    except Z: print('error: division by zero')
    except N: print('error: negative exponent')
    except U as u: print(f'error: unknown variable {u.n}')
