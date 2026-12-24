import os,statistics as S,csv,re,collections
W=os.path.expanduser('~/.cache/pirgano-blood/'); R=W+'res/'
def load(n):
    d=collections.defaultdict(list)
    for i,l in enumerate(open(R+f'measure-{n}.tsv')):
        c=l.rstrip('\n').split('\t')
        if i: d[c[0],c[1]].append(float(c[-1]))
    return d
a,b=load(2),load(3)
q=lambda v:(S.median(v),min(v),max(v)) if len(v)<10 else (S.median(v),S.quantiles(v,n=10,method='inclusive')[0],S.quantiles(v,n=10,method='inclusive')[8])
f=lambda x:(f'{x:.2f}' if x<10 else f'{x:.1f}' if x<100 else f'{x:.0f}').replace('.',',')
rows=[('cold small','En frío, 24 KB (ms)'),('cold median','En frío, 97 KB (ms)'),('cold large','En frío, 895 KB (ms)'),('cold largest','En frío, 2,3 MB (ms)'),
('warm small','En caliente, 24 KB (ms)'),('warm median','En caliente, 97 KB (ms)'),('warm large','En caliente, 895 KB (ms)'),('warm largest','En caliente, 2,3 MB (ms)'),
('cold cache hit','Respuesta desde la caché, proceso nuevo (ms)'),
('memory small','Memoria máxima, 24 KB (MB)'),('memory median','Memoria máxima, 97 KB (MB)'),('memory largest','Memoria máxima, 2,3 MB (MB)'),('memory cache hit','Memoria desde la caché (MB)'),
('pages/s 1 at once','Páginas por segundo, de una en una'),('pages/s 4 at once','Páginas por segundo, 4 a la vez'),('pages/s 8 at once','Páginas por segundo, 8 a la vez'),('memory 8 at once','Memoria, 8 a la vez (MB)')]
t=['| | Rust actual | Blood `--opt 3` | Rust, diseño de Blood |','|---|---|---|---|']
for k,n in rows:
    t.append(f'| {n} | '+' | '.join('{} [{}–{}]'.format(*map(f,q(b[p,k]))) for p in('rust-speed','blood-3','arena-speed'))+' |')
print('\n'.join(t)); print(sorted({k[1]:len(v) for k,v in b.items()}.items()))
dif=sorted((S.median(b[k])/S.median(a[k])-1,k) for k in b if k in a); print(dif[:4],dif[-6:])
rat=lambda d,k,x='rust-speed',y='blood-3':S.median(d[x,k])/S.median(d[y,k])
for k,_ in rows: print(k,*(f'{rat(d,k):.2f}/{rat(d,k,"arena-speed"):.2f}' for d in(a,b)))
comp=collections.defaultdict(list)
for l in open(R+'compilar.txt'):
    m=re.match(r'(\S+) \S+ rc=0 (\d+)',l); m and comp[m[1]].append(int(m[2])/1e3)
for l in open(R+'editar.txt'):
    m=re.search(r'((?:rust|blood)\S*-edit) rc=0 (\d+)',l); m and comp[m[1]].append(int(m[2])/1e3)
g=lambda k:'{} s [{}–{}]'.format(*map(f,(S.median(comp[k]),min(comp[k]),max(comp[k]))))
c=['| Compilar (mediana [mínimo–máximo]) | Rust | Blood |','|---|---|---|']+[f'| {n} | {g("rust"+k)} | {g("blood"+k)} |' for k,n in(('-clean','Desde cero, optimizado'),('-edit','Tras un cambio de código, optimizado'),('dev-clean','Desde cero, desarrollo'),('dev-edit','Tras un cambio de código, desarrollo'))]
print('\n'.join(c))
tam=[l.split() for l in open(W+'recorte2/tabla.txt') if 'rc=0' in l]; tam={x[0]:int(x[2][6:]) for x in tam}
N=[('base','Como hoy','—'),('s-fat','LTO completo','Nada; compila más lento'),('z-fat','LTO completo y `z` por defecto','Algo de rapidez, salvo en las bibliotecas que ya van para velocidad'),('z-todo','Lo mismo, y también esas bibliotecas a `z`','Rapidez al leer páginas'),('z-fat-sin-impersonate','`z` sin `impersonate`','Los buscadores que piden imitar a un navegador'),('z-fat-minimo','`z` sin funciones opcionales','Lo anterior, los buscadores web y `scrape`'),('z-todo-minimo','Todo a `z`, sin funciones opcionales','Todo lo anterior'),('base-full','Con `full` (modelos locales)','Nada; es la versión completa')]
r=[f'| {n} | {f(tam[k]/1e6)} MB | {(tam[k]/tam["base"]-1)*100:+.0f} % | {p} |'.replace('+0 %','—') for k,n,p in N if k in tam]
print('\n'.join(r))
if __import__('sys').argv[1:]==['write']:
    s=open(R+'informe.md').read()
    for k,v in(('@MEDIDA','\n'.join(t)),('@COMPILA','\n'.join(c)),('@RECORTE_TABLA','\n'.join(r)),('@INVENTARIO',open(R+'inventario.md').read().strip())): s=s.replace(k,v)
    O=os.path.expanduser('~/.cache/pirgano-informes/'); open(O+'blood-prueba.md','w').write(s)
    with open(O+'blood-prueba-datos.tsv','w') as h:
        w=lambda *x:h.write('\t'.join(map(str,x))+'\n'); w('seccion','programa','medida','detalle','valor')
        for n,d in((2,a),(3,b)):
            for (p,k),v in d.items():
                for x in v: w(f'medicion-{n}',p,k,'',x)
        for k,v in comp.items():
            for x in v: w('compilar',k,'segundos','',x)
        for k,v in tam.items(): w('recorte',k,'bytes','',v)
        for x in sorted(os.listdir(W+'v')): w('tamano',x,'bytes','',os.path.getsize(W+'v/'+x))
        for n in('red-rust-1','red-rust-2','red-blood-1','red-blood-2','h2-curl','h2-blood','pdfs','pdfs-hostiles'):
            for l in open(R+n+'.tsv'):
                x=l.rstrip('\n').split('\t'); i=2 if n[:3]=='red' else 0
                w(n,'',x[i],'',' | '.join(x[:i]+x[i+1:]))
        for n in('arena-body.txt','arena-tab.txt','enc2.txt','enc3.txt','mcp2.txt','sqlite.txt','sqlite-rondas.txt','fid2.txt'):
            for l in open(R+n):
                if l.strip(): w('comprobacion','',n,'',l.strip().replace('\t',' | ')[:400])
