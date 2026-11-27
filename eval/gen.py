"""Generate hidden test inputs and expected outputs from each task's ref.py."""
import os, random, subprocess, sys
R = random.Random(7)
HERE = os.path.dirname(os.path.abspath(__file__))
def names(k): return [''.join(R.choice('abcdefgh') for _ in range(R.randint(1,3))) for _ in range(k)]
cases = {
 'wordfreq': ["", "Hello, hello WORLD! world? hello.", "one", "b a b a c c", "It's the end-of-the line; the END.\n\nthe"]
   + [' '.join(R.choice(['alpha','beta','Gamma','delta','x','y','z','Beta']) + R.choice(['',',','.','!',' 42 ']) for _ in range(200)) for _ in range(3)],
 'rpn': ["3 4 +\n5 1 2 + 4 * + 3 -\n\n2 3 4 * +", "1 0 /\n7 -2 /\n-7 2 /\n1 +\n1 2\nfoo\n  4   5   *  ", "9223372036854775806 1 +\n-5 -5 -"]
   + ['\n'.join(' '.join(str(R.randint(-9,9)) if i%2==0 or R.random()<0.3 else R.choice('+-*/') for i in range(R.randint(1,9))) for _ in range(30)) for _ in range(3)],
 'dijkstra': ["3\na b 1\nb c 2\na c 5\na c\nc a\na a\na z\nz z", "4\nx y 1\ny z 1\nx w 1\nw z 1\nx z\n\nz x", "1\np q 0\np q\nq p\nr s"]
   + [None]*3,
 'ledger': ["open alice\nopen bob\ndeposit alice 100\ntransfer alice bob 30\nwithdraw bob 50\nwithdraw bob 30\nopen alice\ndeposit carol 5\ndeposit bob -5\ndeposit bob 1.5\nfly away\ntransfer alice carol 1\ntransfer carol alice 1",
   "deposit x 1\nopen x\n\nwithdraw x 0\nwithdraw x 1\ndeposit x 10 extra\nopen y\ntransfer y x 1\ntransfer x y 10\ntransfer x x 1"] + [None]*3,
 'orders': ["new a\nnew b\npay a\nship a\ndeliver a\ncancel b\nnew a\npay c\nship b\nrefund a\npay\nnew c\npay c\ncancel c\ndeliver c",
   "new o1\nnew o2\nship o1\npay o1\npay o1\ncancel o1\nnew o3\npay o3\nship o3\ncancel o3\ndeliver o3"] + [None]*3,
 'exprcalc': ["1 + 2 * 3\n(1 + 2) * 3\n-3 - -3\n7 / -2\n10 / (5 - 5)\n2 *\n(1 + 2\n1 + 2)\n3 $ 4\n--4\n  8/2/2  \n-(2+3)*2\n1 2"] + [None]*3,
 'toposort': ["a: b c\nb: c\nc:", "build: compile link\ncompile: parse\nlink: compile\nparse:\ntest: build", "x: y\ny: z\nz: x\nw:", "a: b\na: c\nd: a\nc:"] + [None]*2,
 'intervals': ["3\n1 3\n4 6\n10 12\n? 5\n? 7\n? 10", "2\n5 5\n5 5\n? 5\n? 4", "1\n-3 3\n? 0\n? -4"] + [None]*3,

 'jsonagg': ['{"orders": []}', '{"orders": [{"id": "a", "customer": "bob", "status": "paid", "items": [{"sku": "x", "qty": 2, "price": 3.5}, {"sku": "y", "qty": 1, "price": 10}]}, {"id": "b", "customer": "amy", "status": "cancelled", "items": [{"sku": "x", "qty": 9, "price": 1.25}]}, {"id": "c", "customer": "bob", "status": "created", "items": []}]}',
   '{"orders": [{"id": "a", "customer": "bob", "status": "paid", "items": [{"sku": "x", "qty": 2}]}]}', '{"orders": [1, 2]}', '{"orders": [', 'null', '[]',
   '{\n  "orders" : [ { "id":"q","customer":"zed","status":"paid","items":[{"sku":"b","qty":3,"price":19.99},{"sku":"a","qty":3,"price":0.01}] } ]\n}'] + [None]*3,
 'lru': ["capacity 2\nput a 1\nput b 2\nget a\nput c 3\nget b\ndump\nput a 9\nget a\ndel c\ndel c\ndump\nfrob\nget\nput x", "capacity 1\nget z\nput z 1\nput y 2\ndump\ndel y\ndump"] + [None]*3,
 'bigmul': ["2 + 2\n0 * 5\n-0 + 0\n007 - 7\n-5 * 4\n99999999999999999999 + 1\n-123456789012345678901234567890 * 987654321098765432109876543210\n5 - 10\n-5 - -10"] + [None]*3,
 'orders2': ["new a\nnew b\npay a\nship a\ndeliver a\nreturn a\nreturn a\nnew c\npay c\nhold c\nship c\ncancel c\nnew d\npay d\nhold d\nrelease d\nship d\nnew e\ncancel e\nhold b\nzap b\nreturn"] + [None]*4,
 'exprcalc2': [open(os.path.join(HERE, 'tasks/exprcalc2/sample.txt')).read().rstrip('\n')] + [None]*4,
}
def rnd(task):
    if task == 'dijkstra':
        ns = names(8); E = R.randint(5, 14)
        lines = [str(E)] + [f"{R.choice(ns)} {R.choice(ns)} {R.randint(0,9)}" for _ in range(E)]
        return '\n'.join(lines + [f"{R.choice(ns)} {R.choice(ns)}" for _ in range(8)])
    if task == 'ledger':
        ns = ['ann','bo','cy','dee']; out=[]
        for _ in range(60):
            c = R.choice(['open','deposit','withdraw','transfer','open','bogus'])
            a = R.choice(['5','17','0','x','100','3'])
            out.append({'open':f"open {R.choice(ns)}",'deposit':f"deposit {R.choice(ns)} {a}",'withdraw':f"withdraw {R.choice(ns)} {a}",'transfer':f"transfer {R.choice(ns)} {R.choice(ns)} {a}",'bogus':'bogus'}[c])
        return '\n'.join(out)
    if task == 'orders':
        ids=['o1','o2','o3','o4','o5']; out=[]
        for _ in range(50):
            e=R.choice(['new','pay','ship','deliver','cancel','new','pay','ship','deliver','zap'])
            out.append(f"{e} {R.choice(ids)}")
        return '\n'.join(out)
    if task == 'exprcalc':
        def ex(d):
            if d==0 or R.random()<0.3: return str(R.randint(0,20))
            r=R.random()
            if r<0.15: return '-'+ex(d-1)
            if r<0.3: return '('+ex(d-1)+')'
            return ex(d-1)+R.choice([' + ',' - ','*',' / ']) +ex(d-1)
        return '\n'.join(ex(4) for _ in range(25))
    if task == 'toposort':
        ns=names(9); out=[]
        for n in ns:
            ds=[d for d in R.sample(ns,R.randint(0,2)) if d<n or R.random()<0.08]
            out.append(f"{n}: {' '.join(ds)}")
        return '\n'.join(out)
    if task == 'jsonagg':
        custs=['amy','bob','cy','dee']; skus=['k','m','a','zz']
        orders=[]
        for i in range(R.randint(1,8)):
            items=[{"sku":R.choice(skus),"qty":R.randint(0,5),"price":R.choice([1,2.5,0.99,19.99,7.25,100])} for _ in range(R.randint(0,4))]
            orders.append({"id":f"o{i}","customer":R.choice(custs),"status":R.choice(['created','paid','cancelled']),"items":items})
        import json as J
        return J.dumps({"orders":orders}, indent=R.choice([None,2]))
    if task == 'lru':
        ks='abcdef'; out=[f"capacity {R.randint(1,4)}"]
        for _ in range(60):
            c=R.choice(['put','put','get','get','del','dump'])
            out.append({'put':f"put {R.choice(ks)} {R.randint(0,99)}",'get':f"get {R.choice(ks)}",'del':f"del {R.choice(ks)}",'dump':'dump'}[c])
        return '\n'.join(out)
    if task == 'bigmul':
        def num():
            n=''.join(R.choice('0123456789') for _ in range(R.randint(1,300)))
            return (R.choice(['','-']))+n
        return '\n'.join(f"{num()} {R.choice('+-*')} {num()}" for _ in range(30))
    if task == 'orders2':
        ids=['o1','o2','o3','o4']; out=[]
        for _ in range(70):
            e=R.choice(['new','pay','ship','deliver','cancel','return','hold','release','new','pay','ship','deliver','zap'])
            out.append(f"{e} {R.choice(ids)}")
        return '\n'.join(out)
    if task == 'exprcalc2':
        vs=['x','y','n_1']
        def ex(d):
            if d==0 or R.random()<0.3:
                return R.choice([str(R.randint(0,20)), R.choice(vs)])
            r=R.random()
            if r<0.1: return '-'+ex(d-1)
            if r<0.25: return '('+ex(d-1)+')'
            if r<0.35: return str(R.randint(0,5))+'^'+str(R.randint(0,4))
            return ex(d-1)+R.choice([' + ',' - ','*',' / ',' % ']) +ex(d-1)
        out=[]
        for _ in range(30):
            out.append(f"let {R.choice(vs)} = {ex(3)}" if R.random()<0.35 else ex(4))
        return '\n'.join(out)
    if task == 'intervals':
        n=R.randint(3,10); out=[str(n)]
        for _ in range(n):
            s=R.randint(-20,40); out.append(f"{s} {s+R.randint(0,6)}")
        return '\n'.join(out+[f"? {R.randint(-25,50)}" for _ in range(6)])
only = sys.argv[1:]
for task, ins in cases.items():
    if only and task not in only: continue
    d = os.path.join(HERE, 'tasks', task, 'tests'); os.makedirs(d, exist_ok=True)
    for i, inp in enumerate(ins):
        if inp is None: inp = rnd(task)
        inp = inp + '\n' if inp else inp
        if task == 'exprcalc2':
            while any(abs(int(x)) >= 2**62 for x in subprocess.run([sys.executable, os.path.join(HERE,'tasks',task,'ref.py')], input=inp, capture_output=True, text=True).stdout.split() if x.lstrip('-').isdigit()):
                inp = rnd(task) + '\n'
        out = subprocess.run([sys.executable, os.path.join(HERE,'tasks',task,'ref.py')], input=inp, capture_output=True, text=True, check=True).stdout
        open(os.path.join(d, f'{i}.in'),'w').write(inp); open(os.path.join(d, f'{i}.out'),'w').write(out)
    print(task, len(ins))
