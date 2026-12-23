#!/usr/bin/env python3
"""Compare document CLI behavior against isolated loopback fixtures, never live providers."""
import html, http.server, json, os, pathlib, ssl, subprocess, tempfile, threading, time, urllib.parse

build=os.environ.get('PIRGANO_FIXTURE_BUILD','current')
bin_path=os.environ.get('PIRGANO_FIXTURE_BIN','target/debug/pirgano')
base = pathlib.Path(tempfile.mkdtemp(prefix='petrel-pr1-reval-'+build+'-'))
print('artifact', base, flush=True)
if build!='current': print('WARNING: label',build,'is not "current": checks written for the current build are skipped',flush=True)
link=json.loads(subprocess.check_output(['ip','-j','link','show'],text=True))
if {row['ifname'] for row in link} != {'lo'}:
    raise SystemExit('Refuse to run unless namespace has only loopback')
r = subprocess.run(['ip','route','show'],check=True,capture_output=True,text=True)
if r.stdout.strip() or subprocess.check_output(['ip','-6','route','show','default']).strip():
    raise SystemExit('Refuse to run with any external route')
ip='93.184.215.14'
subprocess.run(['ip','addr','add',ip+'/32','dev','lo'],check=True)
mock_hosts=['www.publisher.test','source.test','archive.test','api.mwmbl.org','photon.komoot.io','www.wikidata.org','publisher.test','www.openstreetmap.org','website-tag.test','nominatim.openstreetmap.org','api.openstreetmap.org']
hosts=base/'hosts'; hosts.write_text('127.0.0.1 localhost\n'+ip+' '+' '.join(mock_hosts)+'\n')
subprocess.run(['mount','--bind',str(hosts),'/etc/hosts'],check=True)
# Create a test-only trust root for a fully isolated mocked HTTPS server.
def ssl_run(*args):
    subprocess.run(['openssl',*args],cwd=base,check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
ssl_run('req','-x509','-newkey','rsa:2048','-nodes','-days','1','-keyout','ca.key','-out','ca.pem','-subj','/CN=Offline Fixture CA','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign')
ssl_run('req','-new','-newkey','rsa:2048','-nodes','-keyout','server.key','-out','server.csr','-subj','/CN=publisher.test')
(base/'server.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName='+','.join('DNS:'+name for name in mock_hosts)+'\n')
ssl_run('x509','-req','-in','server.csr','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-out','server.pem','-days','1','-extfile','server.ext')
fixture=json.loads(pathlib.Path(__file__).with_name('fixtures').joinpath('locality-replay.json').read_text())
old={d['query']:d for d in fixture['previews']}
leighton=fixture['leighton']
neo_lines=['LA NEOMUDÉJAR','C/ Antonio Nebrija, s/n','28007 Madrid']
contacts='<section>'+''.join('<p>'+html.escape(x)+'</p>' for x in neo_lines)+'</section>'
split='<section>'+''.join('<p>'+html.escape(x)+'</p>' for x in neo_lines[:2])+'</section><section><p>'+html.escape(neo_lines[2])+'</p></section>'
log=[]
case=''
subject=''

def hits(choices):
    return [{'url':url,'title':[{'value':title}],'extract':[{'value':snippet}]} for url,title,snippet in choices]

def point(id=29989787, city='Amsterdam', district=None, country='Netherlands'):
    return {'type':'Feature','geometry':{'type':'Point','coordinates':[4.8852,52.3599]},'properties':{'osm_type':'W','osm_id':id,'osm_key':'tourism','osm_value':'museum','name':'Rijksmuseum','city':city,'district':district,'street':'Museumstraat','postcode':'1071 XX','website':'https://website-tag.test/private-lead','phone':'PRIVATE_TAG','country':country}}

class Server(http.server.ThreadingHTTPServer):
    daemon_threads=True

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_GET(self):
        host=self.headers.get('Host','').split(':')[0]; url=urllib.parse.urlsplit(self.path); kw=urllib.parse.parse_qs(url.query)
        log.append({'host':host,'path':url.path,'args':kw,'cookie':self.headers.get('Cookie'),'auth':self.headers.get('Authorization')})
        status, body, ct, headers=200,'','application/json',{}
        if host=='api.mwmbl.org' and url.path=='/api/v1/search/':
            if case.startswith('public-'):
                if case.startswith('public-budget-'): time.sleep(index_delay)
                if case=='public-topic-expand' and sum(v['host']==host for v in log[case_start:])==1:
                    body=json.dumps(hits(incidental))
                elif case=='public-expand' and sum(v['host']==host for v in log[case_start:])==1:
                    body=json.dumps(hits([('http://archive.test/news/'+str(n),'Orchid Library Kenton news '+str(n),'Kenton') for n in range(3)]))
                else: body=json.dumps(hits(choices))
            elif case.startswith('grant-'):
                body=json.dumps(hits([('http://publisher.test/contact',subject+' visitor guide',subject+' overview')]))
            elif case=='mwmbl-invalid': body='not JSON'
            elif case=='mwmbl-late': time.sleep(1.3); body='[]'
            else:
                if case.startswith(('contact','locality-false-positive','historical','explicit')) or case in ('van-gogh-redirect','robots-deny','robots-unavailable','site-403','site-429'):
                    body=json.dumps(hits([('http://publisher.test/contact',subject+' visitor information',subject+' details')]))
                else:
                    rows=old.get(subject,{}).get('candidates',[])
                    body=json.dumps(hits([(c['url'],c['title'] or '',c['snippet'] or '') for c in rows]),ensure_ascii=False)
        elif host=='photon.komoot.io' and url.path=='/api/':
            if case=='photon-403': status=403
            elif case=='photon-429': status=429; headers={'Retry-After':'60'}
            elif case=='photon-redirect': status=302; headers={'Location':'https://website-tag.test/blocked-redirect'}
            else:
                features={'osm-exact':[point()], 'osm-ambiguous':[point(),point(7)], 'osm-wrong-city':[point(city='Rotterdam')], 'osm-district-collision':[point(city='Rotterdam',district='Amsterdam')], 'osm-duplicate':[point(),point()], 'osm-country-alias':[point(),point(7,country='Belgium')], 'osm-country-conflict':[point(country='Belgium')], 'osm-country-missing':[point(country=None)]}.get(case,[])
                if case.startswith('record-'):
                    features=records[case]
                body=json.dumps({'features':features})
        elif host=='www.wikidata.org' and url.path=='/w/api.php':
            code='permissiondenied' if case=='wikidata-explicit-block' else 'badvalue'
            body=json.dumps({'error':{'code':code,'info':'PRIVATE_DIAGNOSTIC_URL https://website-tag.test/secret'}})
        elif case.startswith('public-') and host in ('archive.test','publisher.test','www.publisher.test','source.test'):
            if url.path=='/robots.txt':
                ct='text/plain'
                body='User-agent: *\nDisallow: /blocked\n'
                if case.startswith('public-pair-') and host in denied:
                    body='User-agent: *\nDisallow: /'
                if case=='public-pair-media' and host=='archive.test': ct='text/html'
                if case=='public-clock-denied': body='User-agent: *\nDisallow: /restricted/'
                if case=='public-title-deny' and host=='source.test':
                    body='User-agent: *\nDisallow: /'
                if case=='public-redirect-policy':
                    status,headers=301,{'Location':'/other'}
                if case.startswith('public-secure') and not isinstance(self.connection,ssl.SSLSocket):
                    # A refusal is not a redirect, whatever its Location says.
                    status={'public-secure-refused':403,'public-secure-busy':429}.get(case,301)
                    headers={'Location':'https://publisher.test/robots.txt'}
                if case=='public-secure-loop':
                    status,headers=301,{'Location':'https://'+('publisher.test' if host.startswith('www.') else 'www.publisher.test')+'/robots.txt'}
                if case=='public-secure-deny' and isinstance(self.connection,ssl.SSLSocket): body='User-agent: *\nDisallow: /'
                if case=='public-deny-policy': status=403
                if case=='public-bad-type': ct='text/html'
                if case=='public-bad-parser': body='User-agent: *\nDisallow: private'
                if case=='public-deny-glob': body='User-agent: *\nDisallow: */restricted/*'
                if case=='public-globs': body='User-agent: External Reader/2.0\nDisallow: *\nUser-agent: *\nDisallow: */restricted/*'
                if case=='public-recover' and host=='archive.test': body='User-agent: *\nDisallow: /'
                if case=='public-timeout': time.sleep(1)
            else:
                ct='text/html'
                if case=='public-parallel':
                    parallel.wait(timeout=1.5)
                if case=='public-redirect':
                    status,headers=302,{'Location':'https://website-tag.test/other'}
                if case=='public-challenge':
                    body='<html><title>Bot Verification</title><p>Verifying that you are not a robot...</p></html>'
                elif url.path in ('/','/profile'):
                    body=('<html><title>Orchid Library</title><article><h1>Orchid Library in Kenton</h1>'
                          '<p>The library is a public research centre for students and schools.</p>'
                          '<p><a href="/collections">Manuscripts</a> <a href="/collections?tracking=1">Manuscripts</a>'
                          '<a href="https://website-tag.test/collections">Manuscripts</a></p>'
                          '<p>Visitors are welcome to use the catalogue and arrange an appointment with the librarian. Access to study rooms and general reference services is free of charge.</p></article></html>')
                else:
                    body=('<html><title>Orchid Library</title><article><h1>Orchid Library in Kenton</h1>'
                          '<p>The library holds medieval manuscripts and rare books donated by local families.</p>'
                          '<p>The library is a public research centre for students and schools.</p>'
                          '<p>Visitors are welcome to use the catalogue and arrange an appointment with the librarian. Access to study rooms and general reference services is free of charge.</p></article></html>')
                if case in ('public-default','public-es','public-limit-default','public-expand') and url.path=='/':
                    caption='Cómo llegar' if case=='public-es' else 'Plan a visit'
                    body=body.replace('Manuscripts</a>',caption+'</a>').replace('Orchid Library in Kenton','Orchid Library')
                if case.startswith('public-clock-'):
                    body=clock_body
                    if url.path=='/details': body=clock_profile
                    if host=='archive.test': body=clock_other
                    if case=='public-clock-chain':
                        time.sleep(7.5 if url.path=='/' else 7.95)
                    if case=='public-clock-cap': time.sleep(16)
                    if case=='public-clock-slow': time.sleep(3.25)
                if case.startswith('public-table-'):
                    body=table_page
                    if host=='archive.test' or url.path=='/local':
                        body=profile
                    if host=='publisher.test':
                        body='<html><title>History</title><p>Unrelated news</p></html>'
                if case.startswith('public-title-'):
                    location='Dover' if case=='public-title-wrong' else 'Kenton'
                    entity='Other Institute' if case=='public-title-foreign' else 'Orchid Library'
                    body=('<html><title>'+entity+'</title><article><h1>'+entity+'</h1>'
                          '<p>'+entity+' is located in '+location+', United Kingdom.</p>'
                          '<p>The collection includes rare books and medieval manuscripts donated to the library by readers.</p>'
                          '<p>Visitors are welcome to use the catalogue and arrange an appointment with the librarian. Access to study rooms and general reference services is free of charge.</p></article></html>')
                if case.startswith('public-pair-'):
                    if case=='public-pair-http' and host=='archive.test': status=403
                    detail=pair_detail if host=='source.test' or single else 'There will be further announcements later this year.'
                    body=('<html><title>'+subject+'</title><article><h1>'+subject+'</h1>'
                        '<p>Visitors from '+town+' are welcome to request more information about the project.</p>'
                        '<p>Background materials are available by appointment at the reference desk. Contact the team for further information about access and services for visiting researchers.</p>'
                        '<p>'+detail+'</p></article></html>')
                if case.startswith('public-topic-'):
                    body=topic_page
                    if case=='public-topic-links' and url.path=='/':
                        body=body.replace('</article>', '<p><a href="/past">History</a> <a href="/news/event">Orchid Library history festival</a></p></article>')
                    if url.path.startswith('/news/') or host=='archive.test':
                        body='<html><title>Orchid Library news</title><article><p>Tickets for the festival are available at other venues around the city of Kenton.</p></article></html>'
                if case.startswith('public-budget-'):
                    body=budget_article
                    time.sleep(body_delay)
                if case=='public-claim':
                    body=('<html><title>'+html.escape(subject)+'</title><article><h1>'+html.escape(subject)+'</h1>'
                        +''.join('<p>'+html.escape(part)+'</p>' for part in claim.split('\n'))+
                        '<p>Visitors are welcome to use the catalogue and arrange an appointment with the staff. Access to study rooms and general reference services is free of charge.</p></article></html>')
                if case=='public-hostile': body='<html><title>Orchid Library</title><article><p>'+hostile+'</p></article></html>'
                if case=='public-load':
                    body='<html><title>Orchid Library</title><article>'+''.join(f'<p>Paragraph {n} of long article</p>' for n in range(38000))+'</article></html>'
                if case=='public-child' and url.path=='/profile':
                    body=body.replace('href="/collections"','href="/profile/collections"')
                if case=='public-irrelevant' and url.path=='/':
                    body=body.replace('Manuscripts</a>', 'Other</a>').replace('</article>', '<p><a href="/news">People help us find rare books</a> <a href="/manuscripts">Advertising</a></p></article>')
                if case=='public-fields':
                    body=body.replace('</article>','<dl><dt>Research areas</dt><dd>Printmaking</dd><dt hidden>Research</dt><dd>hidden</dd></dl><table><tr><th>Manuscripts</th><td>120</td></tr></table></article>')
                if case=='public-long-menu' and url.path=='/':
                    menu=''.join(f'<a href="/news/{n}">Event number {n}</a>' for n in range(45))
                    body=body.replace('<article>',f'<nav>{menu}</nav><article>')
        elif host=='publisher.test':
            if url.path=='/robots.txt':
                ct='text/plain'; body='User-agent: *\nDisallow: /contact\n' if case in ('robots-deny','grant-robots') else 'User-agent: *\nDisallow:\n'
                if case=='robots-unavailable': ct,body='application/json','{"error":"unavailable"}'
            elif url.path=='/contact':
                ct='text/html'
                if case in ('grant-full','grant-partial','grant-compact'):
                    body=('<html><title>Elm Archive</title><article><h1>Elm Archive in Halifax, Canada</h1>'
                          '<p>Elm Archive is a public research centre for local maritime history.</p>'
                          '<p>Elm Archive holds a collection of navigation charts and historic logbooks.</p>'
                          +('' if case=='grant-compact' else '<p>Visitors can consult original records in the reading room. The catalogue also includes descriptions of coastal routes, correspondence and personal diaries from private donors. Please contact the team to arrange a visit or ask about the collections.</p>')+'</article></html>')
                elif case.startswith('grant-'):
                    body='<html><title>'+html.escape(subject)+'</title><article><p>'+html.escape(passage)+'</p></article></html>'
                elif case=='van-gogh-redirect': status,headers=301,{'Location':'/other'}
                elif case=='site-403': status=403
                elif case=='site-429': status,headers=429,{'Retry-After':'60'}
                elif case.startswith('locality-false-positive'):
                    body='<html><title>La Neomudéjar</title><article><h2>Programa en Ecuador</h2><p>El proyecto de Quito presenta varias instalaciones durante la temporada.</p><p>Quienes nos siguen desde Madrid pueden leer la nota completa en nuestra revista digital.</p></article></html>'
                elif case.startswith('historical-pair-'):
                    body=pair_pages[case]
                elif case.startswith('historical-scope-'):
                    # Long enough to keep the heading separate from the passage.
                    filler='The library provides a quiet reading room for researchers and visitors interested in the history of local families and institutions. '
                    body=('<html><title>Leighton Library</title><article><h1>Leighton Library in Dunblane</h1>'
                          '<p>'+html.escape(scope_cases[case][0])+'</p><p>'+filler*4+'</p>'
                          '<p>The library provides access to historical records for researchers and visitors throughout the year.</p></article></html>')
                elif case in ('historical-leighton-notices','historical-leighton-wrapped'):
                    # Two intervening lines of visible text from the captured page.
                    hours,collection,directions=leighton['paragraphs']
                    paragraphs=[
                        'Patron: The Rt Hon. the Lord Robertson of Port Ellen KT',
                        hours,
                        'If you would like to arrange a tour of the Leighton Library for a group at other times, then get in touch with Visits Co-ordinator Alastair MacDonald by clicking here',
                        collection,directions,
                    ]
                    body=('<html><title>Leighton Library</title><article><h1>'+html.escape(leighton['heading'])+
                          '</h1>'+''.join('<p>'+html.escape(p)+'</p>' for p in paragraphs)+'</article></html>')
                    if case=='historical-leighton-wrapped':
                        body=body.replace('<h1>','<div><h1>').replace('</h1>','</h1></div><div>').replace('</article>','</div></article>')
                elif case=='historical-leighton':
                    # Exact stored heading and substantive paragraphs; DOM reconstructed.
                    body='<html><title>Leighton Library</title><article><h1>'+html.escape(leighton['heading'])+'</h1>'+''.join('<p>'+html.escape(p)+'</p>' for p in leighton['paragraphs'])+'</article></html>'
                elif case=='historical-wanlockhead':
                    # Synthetic heading-based form of the release table, not a verbatim body capture.
                    body='<html><title>Museum of Lead Mining</title><article><h1>Museum of Lead Mining in Wanlockhead</h1><p>The Museum of Lead Mining in Wanlockhead is temporarily closed during site improvements. Staff will publish a reopening date when the work is finished.</p></article></html>'
                elif case=='historical-competing-venue':
                    body='<html><title>Leighton Library</title><article><h1>Leighton Library in Dunblane</h1><p>Leighton Library Annex is open until noon and houses its own special manuscript collection.</p><p>The library is open daily and has separate displays.</p></article></html>'
                elif case=='historical-nested-venue':
                    body='<html><title>Leighton Library</title><article><h1>Leighton Library in Dunblane</h1><section><p>The library is open daily and has separate displays of manuscript collections.</p></section></article></html>'
                elif case.startswith('explicit'):
                    content={
                      'explicit-location':'La Neomudéjar se encuentra en Madrid.',
                      'explicit-location-long':'El museo La Neomudéjar se encuentra en Madrid.',
                      'explicit-qualified':'La Neomudéjar se encuentra en Madrid, España.',
                      'explicit-qualified-wrong':'La Neomudéjar se encuentra en Madrid, Colombia.',
                      'explicit-competing-countries':'La Neomudéjar se encuentra en Madrid, España. La Neomudéjar se encuentra en Madrid, Colombia.',
                      'explicit-conflict':'La Neomudéjar se encuentra en Madrid. La Neomudéjar se encuentra en Quito.',
                      'explicit-leighton':'Leighton Library is located in Dunblane. The Leighton Library was founded on the collection of Robert Leighton, Bishop of Dunblane.',
                    }[case]
                    body='<html><title>'+html.escape(subject)+'</title><article><p>'+html.escape(content)+'</p></article></html>'
                else:
                    article=split if case=='contact-split' else contacts
                    if case=='contact-country': article=article.replace('28007 Madrid','28007 Madrid, España')
                    body='<html><title>Museo La Neomudéjar</title><main>'+article+'</main></html>'
            else:
                status=404
        else:
            status=418; body='fixture forbids this request'; ct='text/plain'
        data=body.encode(); self.send_response(status);self.send_header('Content-Type',ct);self.send_header('Content-Length',str(len(data))); self.send_header('Connection','close')
        for k,v in headers.items(): self.send_header(k,v)
        self.end_headers()
        try: self.wfile.write(data)
        except (BrokenPipeError,ConnectionResetError,ssl.SSLError): pass

http=Server((ip,80),Handler); https=Server((ip,443),Handler)
context=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); context.load_cert_chain(base/'server.pem',base/'server.key');https.socket=context.wrap_socket(https.socket,server_side=True)
for svr in (http,https): threading.Thread(target=svr.serve_forever,daemon=True).start()
config=base/'keyless.toml'; config.write_text('[general]\nkeyless=true\n[providers.web_engines]\nenabled=false\nimpersonate=false\n[providers.osm]\nenabled=true\n[providers.wikidata]\nenabled=true\n')
env={'PATH':os.environ['PATH'],'HOME':str(base),'SSL_CERT_FILE':str(base/'ca.pem'),'PIRGANO_KEYLESS':'1','PIRGANO_ENABLE_WEB_ENGINES':'0'}

rows=[]
def run(case_,query,locality,scoped=False,extra=None):
    global case,subject
    case=case_; subject=query; seen=len(log)
    opts=dict(query=query,locality=locality,language='es',time_budget_ms=3000,max_documents=2,facets={'description':['historia','museo']})
    if scoped: opts['publisher_hosts']=['publisher.test']
    if extra: opts.update(extra)
    start=time.monotonic()
    result=subprocess.run(['setpriv','--ambient-caps=-all','--inh-caps=-all','--',bin_path,'--config',str(config),'documents'],env={**env,'PIRGANO_CACHE_DIR':str(base/f'cache-{len(rows)}')},input=json.dumps(opts),capture_output=True,text=True,timeout=18 if case.startswith("public-clock-") else 8)
    ms=round((time.monotonic()-start)*1000)
    try: result.check_returncode(); out=json.loads(result.stdout)
    except Exception:
        print(result.stdout,result.stderr);raise
    visits=log[seen:]
    row={'case':case,'elapsed_ms':ms,'request':opts,'response':out,'http_observed':visits}
    rows.append(row)
    (base/'rows.json').write_text(json.dumps(rows,ensure_ascii=False,indent=2))
    pub=[(d['page']['reason'],len(d['page']['evidence']),len(d['page'].get('unverified_excerpts',[]))) for d in out['documents']]
    print(case,ms,'ms',out['outcome'],out['warnings'],out['provider_stats'],pub,out.get('structured_places',[]),[(v['host'],v['path']) for v in visits],flush=True)
    assert all(v['host'] in ('source.test','archive.test','www.publisher.test','api.mwmbl.org','photon.komoot.io','www.wikidata.org','publisher.test') and v['cookie'] is None and v['auth'] is None for v in visits), visits
    return out,visits

if os.environ.get('PIRGANO_FIXTURE_CLAIMS')=='1':
    # Sentences written by an independent reviewer. None places the venue in the town.
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    claims=json.loads(pathlib.Path(__file__).with_name('fixtures').joinpath('misleading-claims.json').read_text())
    false=[]
    for name,town,claim in claims:
        choices=[('http://publisher.test/p',name,name)]
        o,_=run('public-claim',name,town,extra={'max_documents':1,'facets':{'address':['address','located','situado','adresse'],'history':['founded','history','fundado','opened']}})
        assert any(d['page']['content'] for d in o['documents']),(claim,o)
        if any(d['page']['evidence'] for d in o['documents']): false.append(claim)
    print('MISLEADING CITED',len(false),false)
    assert not false or build=='base'
    print('CLAIM CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_SERVE')=='1':
    # Pages that are one long line of the words the signals look for.
    import concurrent.futures, urllib.request
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    choices=[('http://publisher.test/p','Orchid Library','Kenton')]; case='public-hostile'
    ask={'query':'Orchid Library','locality':'Kenton','language':'en','time_budget_ms':3000,'max_documents':1,'facets':{'address':['address'],'history':['history']}}
    def call(path,data=None):
        start=time.monotonic()
        request=urllib.request.Request('http://127.0.0.1:18080'+path,data and json.dumps(data).encode(),{'Content-Type':'application/json'})
        with urllib.request.urlopen(request,timeout=30) as answer: body=answer.read()
        return time.monotonic()-start,body
    server=subprocess.Popen(['setpriv','--ambient-caps=-all','--inh-caps=-all','--',bin_path,'--config',str(config),'serve','--bind','127.0.0.1:18080'],env={**env,'PIRGANO_CACHE_DIR':str(base/'cache-serve')},stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    try:
        for _ in range(100):
            try: call('/health'); break
            except OSError: time.sleep(.1)
        for words in ('closed ','moved to ','located in Kenton ','12345 Dover '):
            for size in (256<<10,1<<20,4<<20):
                hostile=words*(size//len(words))
                with concurrent.futures.ThreadPoolExecutor(4) as pool:
                    reads=[pool.submit(call,'/v1/documents',ask) for _ in range(4)]
                    health=[]
                    while not all(r.done() for r in reads):
                        health.append(call('/health')[0]); time.sleep(.02)
                    took=[r.result()[0] for r in reads]
                print(repr(words),size,'reads',[round(t,2) for t in took],'slowest health',round(max(health),3),flush=True)
                assert max(took)<4 and max(health)<1
        rss=int(next(l for l in open(f'/proc/{server.pid}/status') if l.startswith('VmHWM')).split()[1])
        print('SERVE CHECKS PASSED, peak MiB',rss//1024)
    finally: server.kill()
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_CLOCK')=='1':
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    def article(content):
        return ('<html><title>Orchid Library</title><article>'+content+
            '<p>The reading room welcomes researchers by appointment. Its holdings include books and maps donated by members of the local community.</p></article></html>')
    def clock_table(town,year):
        return article('<table><caption>Orchid Library</caption><tr><th>City</th><td>'+town+'</td></tr><tr><th>Opened</th><td>'+year+'</td></tr></table>')
    clock_profile=article('<p>Orchid Library is located in Kenton, United Kingdom.</p>')
    first=('http://publisher.test/','Orchid Library in Kenton','Kenton')
    second=('http://archive.test/','Orchid Library Kenton','Kenton')
    for key in ('contact','denied','match','different','other','slow','sufficient','missing-facet'):
        choices=[first]
        clock_other=clock_profile
        clock_body=clock_profile
        facets={}
        if key in ('contact','denied'):
            path='/restricted/details' if key=='denied' else '/details'
            clock_body=article('<p>Orchid Library</p><a href="'+path+'">Contact</a>')
        if key in ('match','different','other'):
            choices.append(second)
            clock_body=clock_table('Kenton','1887')
            clock_other=clock_table('Dover' if key=='other' else 'Kenton','1887' if key=='match' else '1920')
        if key in ('sufficient','missing-facet'):
            facets={'place':['located']} if key=='sufficient' else {'history':['founded']}
            choices.append(('http://archive.test/','Orchid Library','Official website'))
        for budget in ([None,3000,15000] if key=='slow' else [3000,15000]):
            o,visits=run('public-clock-'+key,'Orchid Library','Kenton',extra={'facets':facets,'time_budget_ms':budget})
            gets=[v['path'] for v in visits if v['host'].endswith('.test') and v['path']!='/robots.txt']
            assert len(gets)<=2 and '/restricted/details' not in gets
            pages=[d['page'] for d in o['documents']]
            if build=='beforeclock': continue
            deep=budget==15000
            assert ('extended_public_place_reads' in o['warnings'])==deep
            assert rows[-1]['elapsed_ms']<=(budget or 3000)
            citations=[e for page in pages for e in page['evidence']]
            if key in ('contact','slow'): assert bool(citations)==deep,(key,budget,gets,pages[0]['reason'])
            if key in ('match','different','other','denied'): assert not citations
            flags=[w for w in o['warnings'] if w.startswith('unverified_table_')]
            if deep and key in ('match','different'):
                assert len(flags)==2 and any('possible_conflict' in f for f in flags)==(key=='different'),flags
            else: assert not flags
            if key=='missing-facet' and deep: assert len(gets)==2 and o['facets_without_evidence']==['history']
            if key=='sufficient' and deep: assert citations and len(gets)==1,(gets,citations)
    choices=[first]
    o,visits=run('public-clock-cap','Orchid Library','Kenton',extra={'facets':{},'time_budget_ms':20000})
    assert rows[-1]['elapsed_ms']<=15000 and o['documents'][0]['page']['reason']=='timeout'
    clock_body=article('<p>Orchid Library</p><a href="/details">Contact</a>')
    o,visits=run('public-clock-chain','Orchid Library','Kenton',extra={'facets':{},'time_budget_ms':20000})
    if build!='beforeclock':
        assert len(o['documents'])==2 and o['documents'][1]['page']['reason']=='timeout'
        assert 14000 < rows[-1]['elapsed_ms'] <= 15000
    print('CLOCK CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_TABLE')=='1':
    cfg=config.read_text()+'\n[documents]\npublic_place_reads=true\n[documents.public_title_bases]\nen="https://source.test/pages/"\n'
    config.write_text(cfg)
    def pair(label,value):
        return '<tr><th>'+label+'</th><td>'+value+'</td></tr>'
    def table(rows,title='Orchid Library'):
        return '<table><caption>'+title+'</caption>'+rows+'</table>'
    place=pair('City','Kenton')
    year=pair('Established','1874')
    direct=table(place+year)
    prose='<p>The reading room welcomes researchers by appointment. Its holdings include books and maps donated by members of the local community.</p>'
    profile=('<html><title>Orchid Library</title><article><p>Orchid Library is located in Kenton, United Kingdom.</p>'+prose+'</article></html>')
    option='<a href="/local">Orchid Library (Kenton)</a>'
    for key,markup,expected in [
        ('caption',direct,'1874'),
        ('rich-hint',table(year+pair('Location','Kenton, Yorkshire, UK')+pair('Collection','Prints')),None),
        ('rich-away',table(year+pair('Location','Dover, Kent, UK')+pair('Collection','Prints')),None),
        ('incidental','<p>Visitors may refer to the online catalogue.</p>'+direct,'1874'),
        ('address',table(place+pair('Address','7 Lake Road, Kenton')),'7 Lake Road, Kenton'),
        ('address-away',table(place+pair('Address','7 Lake Road, Dover')),None),
        ('subsection',table('<tr><th colspan="2">Location</th></tr>'+place+pair('Address','7 Lake Road, Kenton')+'<tr><th colspan="2">Other Institute</th></tr>'+year),'7 Lake Road, Kenton'),
        ('ambiguous-country',table(pair('City','Kenton, Dover')+year),None),
        ('header','<table><tr><th colspan="2">Orchid Library</th></tr>'+place+pair('Opened','14 July 1910')+'</table>','14 July 1910'),
        ('es',table(pair('Ciudad','Kenton')+pair('País','Reino Unido')+pair('Inauguración','1910')),'1910'),
        ('fr',table(pair('Ville','Kenton')+pair('Ouverture','1965')),'1965'),
        ('de',table(pair('Stadt','Kenton')+pair('Gründung','1852')),'1852'),
        ('other',table(place+year,'Other Library'),None),
        ('different',table(pair('City','Dover')+year),None),
        ('split',table(place)+table(year,'Other Library'),None),
        ('duplicate',direct+direct,None),
        ('country',table(place+pair('Country','Canada')+year),None),
        ('branches',table(place+pair('Location','Dover')+year),None),
        ('span',direct.replace('<td>1874','<td colspan="2">1874'),None),
        ('section',table(place+'<tr><th colspan="2">Other Library</th></tr>'+year),None),
        ('nested',table(place+pair('Opened',table(year,'Other Library'))),None),
        ('hidden',direct.replace('<td>1874','<td hidden>1874'),None),
        ('identity',table(place+pair('Name','Other Library')+year),None),
        ('conflict',direct+'<p>Orchid Library is located in Dover.</p>',None),
        ('list','<p>Orchid Library may refer to:</p>'+option+direct,None),
        ('multiple','<p>Orchid Library puede referirse a:</p>'+option+option.replace('/local','/second')+direct,None),
        ('indexed','<p>Orchid Library may refer to:</p>'+option,None),
        ('foreign-link','<p>Orchid Library may refer to:</p>'+option.replace('/local','https://archive.test/local'),None),
    ]:
        table_page='<html><title>Orchid Library</title><article>'+markup+prose+'</article></html>'
        choices=[('https://source.test/pages/Orchid_Library','Orchid Library','Kenton')]
        if key=='indexed':
            choices.extend([('http://archive.test/','Orchid Library Kenton','Kenton'),
                            ('http://publisher.test/','Orchid Library | History','Orchid Library in Kenton opened in 1874')])
        o,visits=run('public-table-'+key,'Orchid Library','Kenton, GB' if key in ('country','es') else 'Kenton',extra={'facets':{},'language':'en'})
        pages=[d['page'] for d in o['documents']]
        gets=[v['path'] for v in visits if v['host'].endswith('.test') and v['path']!='/robots.txt']
        assert len(gets)<=2
        if build=='beforetable': continue
        page=pages[0]
        t=page.get('unverified_table')
        hints=[h['excerpt'] for h in page.get('unverified_excerpts',[]) if h['excerpt']['facet']=='history']
        if key=='rich-hint':
            assert len(hints)==1 and hints[0]['heading']=='Orchid Library' and '1874' in hints[0]['excerpt']
        if key in ('rich-away','address-away','duplicate','branches','conflict','section','list','multiple','different','ambiguous-country'):
            assert not hints,(key,hints)
        assert not page['evidence']
        if expected:
            assert t and t['rows'][-1]['value']==expected and t['url']==page['final_url'],(key,t,page['reason'])
            assert t['heading']=='Orchid Library' and t['rows'][-1]['row']==t['heading_row']+len(t['rows'])+int(key=='subsection')
            if key=='subsection': assert t['section']==[1,'Location'] and len(t['rows'])==2
        else: assert not t or key=='split' and len(t['rows'])==1,(key,t)
        if key in ('list','multiple','indexed','foreign-link'):
            assert page['disambiguation'] and not page['evidence']
            if key in ('list','indexed'):
                assert len(pages)==2 and pages[1]['evidence'],(key,gets)
                assert pages[1]['final_url']==('https://source.test/local' if key=='list' else 'http://archive.test/')
            else: assert len(gets)==1
    print('TABLE CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_TITLE')=='1':
    baseline=build=='beforetitle'
    cfg=config.read_text()+'\n[documents]\n'
    for key in ['empty','duplicate','wrong','foreign','deny','off','excluded','scope','lang','limit','unsafe','invalid','disabled','credentials','query','fragment','private','operator']:
        prefix='http://source.test/pages/' if key=='invalid' else 'https://source.test/pages/'
        prefix={'credentials':'https://user@source.test/pages/','query':'https://source.test/pages/?q=',
                'fragment':'https://source.test/pages/#frag','private':'https://127.0.0.1/pages/'}.get(key,prefix)
        expected='https://source.test/pages/Orchid_Library'
        settings=cfg+'public_place_reads='+('false' if key=='off' else 'true')+'\n'
        if key=='excluded': settings+='excluded_publisher_hosts=["source.test"]\n'
        if key=='operator': settings+='publisher_hosts=["archive.test"]\n'
        if not baseline: settings+='[documents.public_title_bases]\nen="'+prefix+'"\n'
        config.write_text(settings)
        choices=[(expected,'Orchid Library','Kenton')] if key=='duplicate' else []
        extra={'facets':{},'language':'es' if key=='lang' else 'en','time_budget_ms':1700}
        if key=='scope': extra['publisher_hosts']=['archive.test']
        if key=='limit': extra['max_documents']=1
        if key=='disabled': extra['search_web']=False
        name='Orchid Library/../Other' if key=='unsafe' else 'Orchid Library'
        o,visits=run('public-title-'+key,name,'Kenton',extra=extra)
        paths=[v['path'] for v in visits if v['host']=='source.test']
        assert all(not v['args'] for v in visits if v['host']=='source.test')
        if key=='duplicate' or (not baseline and key in ('empty','wrong','foreign')):
            assert paths==['/robots.txt','/pages/Orchid_Library'],(key,paths)
            page=o['documents'][0]['page']
            assert page['final_url']==expected
            if key in ('wrong','foreign'):
                assert not page['evidence'] and page['reason'] in ('locality_conflict','entity_unconfirmed')
            else: assert any(e['url']==expected and e['scope_anchor'] for e in page['evidence'])
            if not baseline:
                assert 'operator_title_path' in o['candidates'][0]['discovery_sources']
                if key=='duplicate': assert 'mwmbl' in o['candidates'][0]['discovery_sources']
        elif key=='deny' and not baseline:
            assert paths==['/robots.txt'] and o['documents'][0]['page']['reason']=='robots_denied'
        else: assert not paths,(key,paths)
    print('TITLE CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_PAIR')=='1':
    cfg=config.read_text()+'\n[documents]\npublic_place_reads=true\n'
    dates=[
        ('Garden Pavilion','Truro','Garden Pavilion opened on 29 February 1924.',True),
        ('Teatro Coral','Puebla','El Teatro Coral se inauguró el 7 de mayo de 1910.',True),
        ('Copper Gallery','Leeds','Copper Gallery was established on July 2, 1982.',True),
        ('City Hall','Hull','City Hall opened on 29 February 1911.',False),
        ('Parque del Este','Rosario','Parque del Este abrió el 31 de junio de 1991.',False),
        ('Oak Stadium','Cork','Oak Stadium opened 1910 seats to visitors.',False),
        ('Elm School','York','Other School opened on 13 August 1980.',False),
        ('Hill Museum','Derby','Hill Museum opened an exhibit on 2 March 1985.',False),
    ]
    for key in ['date','deny','media','both','http','excluded','mirror','repeat','limit']+list(range(len(dates))):
        single=isinstance(key,int)
        name,town,pair_detail,positive=dates[key if single else 0]
        if not single and key!='date': pair_detail=name+' opened in 1924.'
        config.write_text(cfg+('excluded_publisher_hosts=["source.test"]\n' if key=='excluded' else ''))
        denied={'archive.test'} if key in ('deny','both','excluded','mirror','repeat') else set()
        if key=='both': denied.add('publisher.test')
        intro=town+' public information about admission and the collection for visitors.'
        first=('http://publisher.test/',name,intro)
        second=('http://archive.test/',name,town)
        if key=='date':
            first=(first[0],name+' '+town,intro)
            second=(second[0],name+' '+town,town)
        extra=(('http://archive.test/other' if key=='mirror' else 'http://source.test/'),name+' | Reference',
               intro if key=='repeat' else town+' '+pair_detail if key=='date' else town)
        choices=[extra] if single else [first,second,extra]
        o,visits=run('public-pair-'+str(key),name,town,extra={'facets':{},'max_documents':1 if key=='limit' else 2})
        gets=[v['host'] for v in visits if v['host'].endswith('.test') and v['path']!='/robots.txt']
        policies=[v['host'] for v in visits if v['path']=='/robots.txt']
        # A refused read (HTTP 403) leaves its slot to one other publisher.
        assert len(gets)<=2+(key=='http') and len(set(policies))==len(policies) and not denied.intersection(gets)
        assert not any(d['page']['evidence'] for d in o['documents'])
        if build=='beforepair': continue
        found=[e['excerpt'] for d in o['documents'] for e in d['page'].get('unverified_excerpts',[]) if e['excerpt']['facet']=='history']
        wanted=positive if single else key in ('date','deny','media','both')+(() if build=='base' else ('http',))
        assert bool(found)==wanted,(key,found,gets,policies)
        if wanted: assert found[0]['url']==extra[0] and found[0]['excerpt']==pair_detail
        if key in ('deny','media','both') or key=='http' and build!='base':
            assert 'alternate_public_publisher' in o['warnings']
            assert sum('policy_observation' in c for c in o['candidates'])==1
        if key in ('excluded','repeat','limit'): assert 'source.test' not in policies
        if key=='limit': assert len(gets)==1
    print('PAIR CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_TOPIC')=='1':
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    profile=('http://publisher.test/','Orchid Library | Museum guide and visitor information','Kenton')
    incidental=[('http://'+host+'/festival-'+str(i),'Orchid Library festival Kenton','Kenton') for i,host in enumerate(['archive.test','directory.test','publisher.test'])]
    for key,detail,expected in [
        ('adverb','Orchid Library was officially established in 1825.','history'),
        ('adverb-es','La Orchid Library se inauguró oficialmente en 1850.','history'),
        ('adjunct','Orchid Library opened to the public in 1910.','history'),
        ('agent','Orchid Library was built by local artisans in 1908.','history'),
        ('capacity','Orchid Library opened 1900 seats to visitors.',None),
        ('count','Orchid Library built 1800 reading rooms.',None),
        ('units','Orchid Library was built in 1500 days.',None),
        ('object','Orchid Library officially opened a new wing in 1975.',None),
        ('negative','Orchid Library was never officially founded in 1825.',None),
        ('other','Other Library was established in 1932.',None),
        ('identity','Orchid Library is a public collection of rare maps.','identity'),
        ('identity-es','Orchid Library es una biblioteca de investigación.','identity'),
        ('duplicate','Orchid Library is a public collection of rare maps based in Kenton that\u00a0welcomes visitors.',None),
        ('neighbor','Orchid Library Annex is a gallery for children.',None),
        ('profile','Orchid Library was established in 1825.','history'),
        ('expand','Orchid Library was established in 1825.','history'),
        ('links','Orchid Library was established in 1825.','history'),
    ]:
        choices=[incidental[0],profile] if key=='profile' else [profile]
        case_start=len(log)
        topic_page=('<html><title>Orchid Library</title><article><h1>Orchid Library</h1>'
            '<p>Visitors from Kenton often ask about the collections and plan their journeys well in advance.</p>'
            '<p>The reading room welcomes students and provides reference materials on weekdays.</p>'
            '<p>'+detail+'</p></article></html>')
        if key=='duplicate':
            topic_page=topic_page.replace('Visitors from Kenton','Visitors')
        o,visits=run('public-topic-'+key,'Orchid Library','Kenton',extra={'facets':{},'max_documents':2 if key=='links' else 1})
        if build=='beforetopic': continue
        paths=[(v['host'],v['path']) for v in visits if v['host'] in ('archive.test','publisher.test') and v['path']!='/robots.txt']
        assert paths==[('publisher.test','/')]+([('publisher.test','/past')] if key=='links' else []),(key,paths)
        if key=='expand': assert 'alternate_place_search' in o['warnings']
        for d in o['documents']:
            page=d['page']
            assert not page['evidence']
            if key=='duplicate':
                assert len(page['unverified_excerpts'])==1
            leads=[e['excerpt'] for e in page.get('unverified_excerpts',[]) if e['excerpt']['facet'] in ('history','identity')]
            assert [e['facet'] for e in leads]==([expected] if expected else []),(key,leads)
            if leads: assert leads[0]['excerpt']==detail and leads[0]['url']==page['final_url']
    print('TOPIC CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_BUDGET')=='1':
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    choices=[('http://publisher.test/','Orchid Library','Kenton')]
    text='The Orchid Library was founded in 1874.'
    table='<table><caption>Orchid Library</caption><tr><th>Established</th><td>1856</td></tr></table>'
    cases=[
        ('fast',0.05,0.1,text,'1874'),
        ('medium',1.05,0.1,text,'1874'),
        ('slow',1.25,0.95,text,'1874'),
        ('late',1.7,0,text,None),
        ('read-timeout',1.2,1.9,text,None),
        ('long-read',0.05,1.8,text,'1874'),
        ('es',0,0,'La Orchid Library se inauguró en 1910.','1910'),
        ('front',0,0,'In 1920, Orchid Library opened.','1920'),
        ('table',0,0,table,'1856'),
        ('other-table',0,0,table.replace('Orchid','Other'),None),
        ('unscoped-table',0,0,table.replace('<caption>Orchid Library</caption>',''),None),
        ('foreign',0,0,'Other Library was founded in 1842.',None),
        ('negation',0,0,'Orchid Library was not founded in 1909.',None),
        ('exhibit',0,0,'Orchid Library opened a new exhibition in 1984.',None),
        ('conflict',0,0,'Orchid Library is located in Dover. '+text,None),
        ('verified',0,0,'Orchid Library is located in Kenton, United Kingdom.',None),
    ]
    for key,index_delay,body_delay,detail,expected in cases:
        budget_article=('<html><title>Orchid Library</title><article><h1>Orchid Library</h1>'
            '<p>Visitors from Kenton often ask about the collections and plan their journeys well in advance.</p>'
            '<p>The reading room welcomes students and provides reference materials on weekdays.</p>'
            + (detail if detail.startswith('<') else '<p>'+detail+'</p>') + '</article></html>')
        if key=='verified':
            budget_article=budget_article.replace('Visitors from Kenton', 'Visitors')
        o,visits=run('public-budget-'+key,'Orchid Library','Kenton',extra={'facets':{}})
        assert sum(v['host']=='api.mwmbl.org' for v in visits)==1
        if build=='beforebudget': continue
        if key=='late':
            assert not o['documents'] and not any(v['host']=='publisher.test' for v in visits)
            continue
        page=o['documents'][0]['page']
        if key=='read-timeout':
            assert page['reason']=='timeout'
            continue
        leads=[e['excerpt'] for e in page.get('unverified_excerpts',[]) if e['excerpt']['facet']=='history']
        assert bool(leads)==bool(expected),(key,leads,page['reason'])
        if expected:
            assert expected in leads[0]['excerpt'] and leads[0]['url']==choices[0][0]
            assert page['place_mentions']['entity_in_title'] and page['place_mentions']['locality_in_body']
        if key=='verified': assert page['evidence']
        else: assert not page['evidence'],(key,page['evidence'])
    print('BUDGET CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_LOAD')=='1':
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    choices=[('http://publisher.test/','Orchid Library','Kenton')]
    o,_=run('public-load','Orchid Library','Kenton',extra={'facets':{}})
    print('Workflow ms',o['latency_ms'],'CLI ms',rows[-1]['elapsed_ms'])
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_SELECTION')=='1':
    config.write_text(config.read_text()+'\n[documents]\npublic_place_reads=true\n')
    root=('http://publisher.test/','Orchid Library','Kenton')
    alt=('http://archive.test/guide','Orchid Library in Kenton','Visitor information')
    for key in ('default','es','limit-default','expand','sufficient','listing','missing','regional','ambiguous','mixed'):
        case_start=len(log)
        choices=[root]
        if key in ('ambiguous','mixed'):
            choices=[('http://'+host+'/guide','Orchid Library in '+town,'Visitor information') for host,town in [('publisher.test','Bath'),('archive.test','Dover'),('directory.test','Glasgow')]]
        if key=='mixed': choices.append(root)
        if key=='listing': choices=[('http://archive.test/tag/news','Orchid Library Kenton','Kenton'),root]
        if key=='missing': choices=[('http://archive.test/','Orchid Library Kenton | Page not found','Kenton'),root]
        if key=='regional':
            choices=[('http://directory.test/en/orchid-library','Orchid Library in Kenton','Kenton'),
                     ('http://directory.co.uk/fr/orchid-library','Orchid Library Kenton','Kenton'),alt]
        extra={'facets':{},'max_documents':1 if key in ('limit-default','listing','missing') else 2}
        o,visits=run('public-'+key,'Orchid Library','Kenton',extra=extra)
        actual=[(v['host'],v['path']) for v in visits if v['host'] in ('archive.test','publisher.test') and v['path']!='/robots.txt']
        if build=='prior': continue
        if key=='ambiguous':
            assert not actual and not o['documents'] and all(c['skipped_reason']=='ambiguous_locality' for c in o['candidates'])
            assert 'alternate_place_search' in o['warnings']
        elif key=='regional':
            assert any(c.get('skipped_reason')=='duplicate_listing' for c in o['candidates']),o['candidates']
            assert actual==[('archive.test','/guide')]
        elif key in ('default','es','expand'):
            assert actual==[('publisher.test','/'),('publisher.test','/collections')],actual
            assert not o['facets_without_evidence']
            if key=='expand': assert 'alternate_place_search' in o['warnings']
        else: assert actual==[('publisher.test','/')],actual
    print('SELECTION CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_ADAPT')=='1':
    baseline=build=='old'
    original=config.read_text()+'\n[documents]\npublic_place_reads=true\n'
    root=('http://publisher.test/','Orchid Library in Kenton','Research')
    archive=('http://archive.test/guide','Orchid Library in Kenton','Research')
    weak=('http://archive.test/guide','Orchid Library','Other town')
    for key in ('globs','deny-glob','deny-policy','redirect-policy','bad-type','bad-parser','timeout','exclude','recover','weak','fields','long-menu','irrelevant','global-nav','child','secure','secure-deny','secure-refused','secure-busy','secure-loop'):
        extra={}
        choices=[root]
        settings=original
        if key=='exclude':
            choices=[root,archive]
            extra['max_documents']=1
            if not baseline: settings+='excluded_publisher_hosts=["publisher.test"]\n'
        if key=='recover': choices=[root,archive]
        if key=='weak': choices=[root,weak]
        if key=='timeout': extra['time_budget_ms']=600
        if key=='irrelevant': extra['facets']={'details':['manuscripts','find us']}
        if key in ('global-nav','child'): choices=[('http://publisher.test/profile',*root[1:])]
        if key=='deny-glob': choices=[('http://publisher.test/restricted/item',*root[1:])]
        config.write_text(settings)
        o,visits=run('public-'+key,'Orchid Library','Kenton',extra={'facets':{'identity':['research'],'details':['manuscripts']},**extra})
        pubs=[(v['host'],v['path']) for v in visits if v['host'] in ('publisher.test','archive.test')]
        actual=[p for p in pubs if p[1]!='/robots.txt']
        docs=[d['page'] for d in o['documents']]
        if baseline: continue
        if key in ('globs','recover','weak','long-menu'):
            assert actual==[('publisher.test','/'),('publisher.test','/collections')],actual
            assert any(c.get('discovered_from')==root[0] for c in o['candidates'])
            assert any(e['facet']=='details' for e in docs[1]['evidence'])
            if key=='recover': assert any(c.get('policy_observation',{}).get('robots')=='denied' for c in o['candidates'])
        elif key in ('secure-refused','secure-busy','secure-loop'):
            assert not [v for v in visits if v['path']=='/'],visits
            robots=[v['host'] for v in visits if v['path']=='/robots.txt']
            assert robots==['publisher.test']+(['www.publisher.test'] if key=='secure-loop' else []),robots
            assert docs[0]['reason']=='robots_unavailable'
        elif key.startswith('secure'):
            # Plain HTTP is never read: the rules come from the HTTPS origin.
            assert actual==([] if key.endswith('deny') else [('publisher.test','/'),('publisher.test','/collections')]),actual
            if key=='secure': assert docs[0]['final_url']=='https://publisher.test/' and docs[0]['http']['robots']=='allowed',docs[0]['http']
            else: assert docs[0]['reason']=='robots_denied'
        elif key=='exclude':
            assert pubs==[('archive.test','/robots.txt'),('archive.test','/guide')],pubs
            assert any(c.get('skipped_reason')=='domain_policy' for c in o['candidates'])
        elif key in ('global-nav','child'):
            expected=[('publisher.test','/profile')]
            if key=='child': expected.append(('publisher.test','/profile/collections'))
            assert actual==expected,actual
        elif key=='irrelevant':
            assert actual==[('publisher.test','/')],actual
        elif key=='fields':
            assert {(f['value'],f['url']) for f in docs[0]['unverified_fields']}=={('Printmaking',root[0]),('120',root[0])}
        else:
            assert not actual and len(pubs)==1
            detail={'deny-glob':'parsed','bad-parser':'invalid_policy','bad-type':'media_type','redirect-policy':'redirect','deny-policy':'access_denied','timeout':'timeout'}[key]
            assert docs[0]['http']['robots_detail']==detail,docs[0]['http']
            if key=='deny-glob': assert docs[0]['reason']=='robots_denied'
    print('ADAPTIVE CHECKS PASSED',len(rows))
    raise SystemExit

if os.environ.get('PIRGANO_FIXTURE_PUBLIC')=='1':
    baseline=build=='before'
    original=config.read_text()
    if not baseline:
        config.write_text(original+'\n[documents]\npublic_place_reads=true\n')
    parallel=threading.Barrier(2)
    root=('http://publisher.test/','Orchid Library','Kenton')
    archive=('http://archive.test/guide','Orchid Library in Kenton','Research and manuscripts')
    best=('http://publisher.test/catalogue','Orchid Library in Kenton','Research and manuscripts')
    for key,choices,extra in [
        ('parallel',[root,archive,best,(best[0]+'#part',*best[1:]),('http://publisher.test/events/','Orchid Library festival','Kenton')],{}),
        ('homonym',[('http://publisher.test/','Orchid Library in Lowton','Research and manuscripts'),
                    ('http://archive.test/guide','Visit Orchid Library in Kenton','Reading rooms')],{'max_documents':1}),
        ('follow',[root],{}),
        ('limit',[root],{'max_documents':1}),
        ('narrow',[root,archive],{'publisher_hosts':['archive.test']}),
        ('blocked',[('http://publisher.test/blocked',*root[1:])],{}),
        ('redirect',[root],{'follow_same_origin':True}),
        ('challenge',[root],{}),
        ('query',[('http://publisher.test/path?private=1',*root[1:])],{}),
        ('mismatch',[('http://publisher.test/','Other Academy','Kenton')],{}),
        ('preview',[root],{'max_documents':0}),
    ]:
        o,visits=run('public-'+key,'Orchid Library','Kenton',extra={'facets':{'identity':['research'],'details':['manuscripts']},**extra})
        actual=[(v['host'],v['path']) for v in visits if v['host'] in ('publisher.test','archive.test') and v['path']!='/robots.txt']
        docs=[d['page'] for d in o['documents']]
        if baseline and key!='narrow':
            assert not actual and not docs
            continue
        if not baseline:
            assert sum(p['http']['content_attempts'] for p in docs)==len(actual)
        if key=='parallel':
            assert set(actual)=={('publisher.test','/catalogue'),('archive.test','/guide')} and len(actual)==2,actual
            assert not parallel.broken and len(o['candidates'])==4 and not o['facets_without_evidence']
        elif key=='follow':
            assert actual==[('publisher.test','/'),('publisher.test','/collections')],(actual,o)
            assert any(e['facet']=='details' and e['url'].endswith('/collections') for e in docs[1]['evidence'])
        elif key in ('narrow','homonym'):
            assert actual==[('archive.test','/guide')]
        elif key in ('query','mismatch','preview','blocked'):
            assert not actual
            if key=='blocked': assert docs[0]['reason']=='robots_denied'
        else:
            assert actual==[('publisher.test','/')]
            if key=='redirect': assert docs[0]['reason']=='redirect_policy'
            if key=='challenge': assert docs[0]['reason']=='access_denied'
    print('PUBLIC CHECKS PASSED',len(rows))
    raise SystemExit

# Standalone, synthetic comparison. The older binary lacks operator host defaults.
if os.environ.get('PIRGANO_FIXTURE_PERMISSIONS')=='1':
    baseline=build=='before'
    original=config.read_text()
    approved=original+'\n[documents]\npublisher_hosts=["publisher.test"]\n'
    def publisher(label,name,town,text,grant=True,extra=None):
        global passage
        passage=text
        config.write_text(approved if grant and not baseline else original)
        result,visits=run('grant-'+label,name,town,extra={'facets':{'identity':[name.split()[-1]]},**(extra or {})})
        assert all('publisher.test' not in str(v['args']) for v in visits)
        return result,[v['path'] for v in visits if v['host']=='publisher.test']
    for label,name,town,text in [
        ('art','Cobalt Gallery','Bristol, GB','Cobalt Gallery is located in Bristol, United Kingdom.'),
        ('books','Biblioteca Municipal do Farol','Lagos, PT','Biblioteca Municipal do Farol fica em Lagos, Portugal.'),
        ('music','Teatro Coral','Rosario, AR','Teatro Coral se encuentra en Rosario, Argentina.'),
    ]:
        o,paths=publisher(label,name,town,text)
        if baseline:
            assert not paths and not o['documents']
        else:
            assert paths==['/robots.txt','/contact'] and 'operator_publisher_hosts_applied' in o['warnings']
            e=o['documents'][0]['page']['evidence']
            assert any(q['facet']=='identity' and q['url']=='http://publisher.test/contact' and q['scope_anchor'] for q in e),o
    o,paths=publisher('short','Faro Biblioteca','Lagos, PT','Faro Biblioteca fica em Lagos, Portugal.')
    assert not any(d['page']['evidence'] for d in o['documents'])
    for label,grant,extra in [('none',False,{}),('narrow',True,{'publisher_hosts':['other.test']}),
                               ('preview',True,{'max_documents':0}),('disabled',True,{'search_web':False})]:
        o,paths=publisher(label,name,town,text,grant,extra)
        assert not paths and not o['documents'] and 'operator_publisher_hosts_applied' not in o['warnings']
    o,paths=publisher('explicit',name,town,text,True,{'publisher_hosts':['publisher.test']})
    assert paths==['/robots.txt','/contact'] and o['documents'][0]['page']['evidence']
    o,paths=publisher('robots',name,town,text)
    assert paths==([] if baseline else ['/robots.txt'])
    o,paths=publisher('conflict',name,town,'Teatro Coral se encuentra en Rosario, Colombia.')
    if not baseline:
        assert o['documents'][0]['page']['reason']=='locality_conflict' and 'verification_no_attributable_document' in o['warnings']
    # Same registry grant in both versions. ES used to be lost as a stop word.
    config.write_text(original+'\n[[documents.sources]]\nentity="Teatro Coral"\nlocality="Rosario, ES"\nurls=["http://publisher.test/contact"]\n')
    passage='Teatro Coral se encuentra en Rosario, España.'
    for key,locality in [('registry-alias','Rosario, Spain'),('registry-other','Rosario, DE'),
                         ('registry-missing','Rosario'),('registry-exact','Rosario, ES')]:
        o,visits=run('grant-'+key,'Teatro Coral',locality,extra={'search_web':False,'facets':{'identity':['teatro']}})
        read=any(v['path']=='/contact' for v in visits)
        expected=key in (('registry-other','registry-missing','registry-exact') if baseline else ('registry-alias','registry-exact'))
        assert read==expected, (key,o)
        if not baseline and read:
            assert o['documents'][0]['page']['evidence']
    config.write_text(original)
    def feature(code,label=None,id=81):
        f=point(id=id,city='Port Victoria',country=label)
        f['properties'].update(name='Aurora Centre',countrycode=code,street='Quay Lane',housenumber='7',postcode='10000')
        return f
    records={'record-code':[feature('ca')],'record-wrong':[feature('us')],
             'record-mismatch':[feature('US','Canada')],'record-valid':[feature('CA','Canada')],
             'record-none':[feature(None)],'record-two':[feature('CA','Canada'),feature('US','United States',82)]}
    for label in records:
        o,visits=run(label,'Aurora Centre','Port Victoria, CA')
        assert not o['documents'] and all(v['host']!='publisher.test' for v in visits)
        valid=label in ('record-valid','record-two',('record-mismatch' if baseline else 'record-code'))
        assert bool(o.get('structured_places'))==valid, o
        if not baseline and valid:
            place=o['structured_places'][0]
            assert set(place['field_sources'])=={'lat','lon','name','locality','country','street_address','postal_code'}
            assert place['field_sources']['street_address']=='properties.street + properties.housenumber'
            assert place['osm_source_url'].endswith('/81') and o['facets_without_evidence']==['description']
        if not baseline and label in ('record-wrong','record-mismatch'):
            assert o['unverified_places'][0]['reason']=='country_conflict'
    records['record-unqualified']=[feature('ca','Canada')]
    o,_=run('record-unqualified','Aurora Centre','Port Victoria')
    assert o['structured_places'] and (baseline or 'catalog_country_not_requested' in o['warnings'])
    for label,detail in [('full','charts'),('partial','admission'),('compact','charts')]:
        o,paths=publisher(label,'Elm Archive','Halifax, Canada','',extra={
            'facets':{'identity':['research'],'details':[detail]}})
        if baseline:
            assert not paths and not o['documents']
        elif label=='compact' and build in ('before','after','base'):
            # Builds up to 99aba9e glued the heading to the minified paragraphs.
            assert o['documents'][0]['page']['unverified_excerpts'] and not o['documents'][0]['page']['evidence']
        else:
            assert o['facets_without_evidence']==(['details'] if label=='partial' else []), o
            assert all(e['scope_anchor'] for e in o['documents'][0]['page']['evidence']), o
            assert ('extraction_missing_facets' in o['warnings'])==(label=='partial')
            assert all(e['scope_anchor']=='Elm Archive in Halifax, Canada' for e in o['documents'][0]['page']['evidence'])
    print('PERMISSION CHECKS PASSED',len(rows))
    raise SystemExit

for q,d in old.items():
    o,v=run('recorded-zero',q,d['locality'])
    assert o['documents']==[] and 'publisher_read_permission_required' in o['warnings'] and all(not c['selected'] for c in o['candidates'])
    assert not o.get('structured_places') and o['timings']['first_evidence_ready_ms'] is None
    assert len(o['candidates'])==len(d['candidates']), q
for label in ['contact-together','contact-split','locality-false-positive','robots-deny','robots-unavailable','site-403','site-429']:
    o,v=run(label,'La Neomudéjar','Madrid',True)
    assert o['documents'], (label,o,v)
    page=o['documents'][0]['page']
    if label=='contact-together': assert any(e['url']=='http://publisher.test/contact' and e['excerpt']=='\n'.join(neo_lines) for e in page['evidence'])
    if label=='contact-split': assert not page['evidence'] and page['reason']=='locality_unconfirmed'
    if label in ('robots-deny','robots-unavailable','site-403','site-429'):
        assert page['reason']=={'robots-deny':'robots_denied','robots-unavailable':'robots_unavailable','site-403':'access_denied','site-429':'rate_limited'}[label] and not page['evidence']
        assert sum(x['path']=='/contact' for x in v)==(0 if label.startswith('robots') else 1)
o,v=run('locality-false-positive-no-facets','La Neomudéjar','Madrid',True,{'facets':{}})
if build=='b3':
    assert o['outcome']=='evidence_found' and 'Quienes nos siguen desde Madrid' in o['documents'][0]['page']['evidence'][0]['excerpt']
else:
    assert o['documents'][0]['page']['reason']=='locality_unconfirmed' and not o['documents'][0]['page']['evidence'] and o['timings']['first_evidence_ready_ms'] is None
    assert o['candidates'][0]['unverified_reason']=='locality_unconfirmed'
leighton_result,_=run('historical-leighton','Leighton Library','Dunblane',True,{'facets':leighton['facets'],'language':'en'})
no_entity,_=run('historical-leighton',None,'Dunblane',False,{'urls':['http://publisher.test/contact'],'search_web':False,'facets':leighton['facets'],'language':'en'})
run('historical-wanlockhead','Museum of Lead Mining','Wanlockhead',True,{'facets':{'practical':['temporarily','closed']},'language':'en'})
for label in ['explicit-location','explicit-location-long','explicit-qualified','explicit-conflict']:
    o,_=run(label,'La Neomudéjar','Madrid',True,{'facets':{}})
    if build=='current':
        p=o['documents'][0]['page']
        if label in ('explicit-location-long','explicit-qualified'):
            assert len(p['evidence'])==1 and p['evidence'][0]['scope_anchor']
        elif label=='explicit-conflict':
            assert not p['evidence'] and p['unverified_excerpts'][0]['reason']=='locality_conflict'
run('explicit-leighton','Leighton Library','Dunblane',True,{'facets':leighton['facets'],'language':'en'})
for extra in ({'search_web':False},{'max_documents':0}):
    o,v=run('catalog-suppression','Rijksmuseum','Amsterdam',extra=extra)
    assert not any(x['host']=='photon.komoot.io' for x in v)
o,v=run('van-gogh-redirect','Van Gogh Museum','Amsterdam',True)
assert o['documents'][0]['page']['reason']=='redirect_policy' and not any(x['path']=='/other' for x in v)
for label in ['osm-exact','osm-ambiguous','osm-wrong-city','osm-district-collision','osm-duplicate','photon-403','photon-429','photon-redirect','mwmbl-invalid','mwmbl-late','wikidata-explicit-block','wikidata-unknown']:
    o,v=run(label,'Rijksmuseum','Amsterdam',extra={'include_wikidata':True} if label.startswith('wikidata-') else None)
    assert o['documents']==[]
    assert all(x['host'] in ('api.mwmbl.org','photon.komoot.io','www.wikidata.org') for x in v)
    assert all(x['cookie'] is None and x['auth'] is None for x in v)
    path=[x for x in v if x['host']=='photon.komoot.io']
    assert len(path)==1 and path[0]['args']=={'q':['Rijksmuseum Amsterdam'],'limit':['10']}
    if label in ('osm-exact','osm-duplicate') or build=='b3' and label=='osm-district-collision':
        assert o['outcome']=='structured_evidence_only' and o['facets_without_evidence']==['description'] and o['timings']['first_evidence_ready_ms'] is None
        p=o['structured_places'][0]; assert p['street_address']=='Museumstraat' and p['postal_code']=='1071 XX' and p['attribution']=='© OpenStreetMap contributors (via Photon)' and p['osm_source_url']=='https://www.openstreetmap.org/way/29989787'
        assert 'website' not in p and 'PRIVATE' not in json.dumps(o)
    else: assert not o.get('structured_places')
    if build!='b3' and label=='osm-district-collision':
        p=o['unverified_places'][0]
        assert o['outcome']=='unverified_place' and p['reason']=='city_conflict' and p['reported_city']=='Rotterdam' and p['reported_district']=='Amsterdam'
        assert not any(key in p for key in ('lat','lon','street_address','postal_code'))
    if label.startswith('photon-'):
        expected={'photon-403':'access_restricted','photon-429':'rate_limited','photon-redirect':'provider_unavailable'}[label]
        assert any(x['provider']=='osm_photon' and x.get('error')==expected for x in o['provider_stats']), o
    if label=='mwmbl-invalid': assert any(x['provider']=='mwmbl' and x.get('error')=='invalid_public_index_json' for x in o['provider_stats'])
    if label=='mwmbl-late': assert any(x['provider']=='mwmbl' and x.get('error')=='deadline' for x in o['provider_stats']) or 'mwmbl: deadline' in o['warnings']
    if label.startswith('wikidata-'):
        expected='access_restricted' if label=='wikidata-explicit-block' else 'upstream_rejected'
        assert any(x['provider']=='wikidata' and x.get('error')==expected for x in o['provider_stats']), o
        assert 'PRIVATE' not in json.dumps(o)
assert len(rows)==36
if build=='current':
    page=leighton_result['documents'][0]['page']
    assert len(page['evidence'])==3 and {e['facet'] for e in page['evidence']}=={'details','identity','locality'}
    assert all(e['scope_anchor']==leighton['heading'] for e in page['evidence'])
    page=no_entity['documents'][0]['page']
    assert not page['evidence'] and len(page['unverified_excerpts'])==3
    assert no_entity['timings']['first_evidence_ready_ms'] is None
print('ALL INDEPENDENT SCENARIOS PASSED',len(rows))
if build!='current':
    print('WARNING: PIRGANO_FIXTURE_BUILD='+build+' SKIPS 67 OF 103 SCENARIOS. Only the label "current" runs them all.')
if build=='current':
    for label,locality,count,reason in [
        ('explicit-qualified','Madrid, Spain',1,None),
        ('explicit-qualified','Madrid, Colombia',0,'locality_conflict'),
        ('explicit-qualified-wrong','Madrid, España',0,'locality_conflict'),
        ('explicit-competing-countries','Madrid',0,'locality_conflict'),
        ('contact-country','Madrid, Spain',1,None),
        ('contact-country','Madrid, Colombia',0,'locality_conflict'),
        ('historical-competing-venue','Dunblane',0,'locality_unconfirmed'),
        ('historical-nested-venue','Dunblane',0,'locality_unconfirmed'),
    ]:
        query='Leighton Library' if label.startswith('historical-') else 'La Neomudéjar'
        o,_=run(label,query,locality,True,{'facets':{'details':['open','collections']} if query=='Leighton Library' else {}})
        p=o['documents'][0]['page']
        assert len(p['evidence'])==count and p['reason']==reason, p
        if not count:
            assert o['candidates'][0]['unverified_reason']==reason and o['timings']['first_evidence_ready_ms'] is None
    for label,verified,reason in [
        ('osm-country-alias',1,'country_conflict'),
        ('osm-country-conflict',0,'country_conflict'),
        ('osm-country-missing',0,'country_unconfirmed'),
    ]:
        o,_=run(label,'Rijksmuseum','Amsterdam, Países Bajos')
        assert len(o.get('structured_places',[]))==verified and not o['documents'], o
        p=o['unverified_places'][0]
        assert p['reason']==reason and not any(k in p for k in ('lat','lon','street_address','postal_code'))
    scope_cases={
        'historical-scope-same': ('The library is open daily and holds a large collection of historic books.', True),
        'historical-scope-negation': ('The library is not in Dunblane. It is open daily and holds a large collection of books.', False),
        'historical-scope-hours': ('The library is open daily in Glasgow and holds a large collection of paintings.', False),
        'historical-scope-apposition': ('Leighton Library, located in Glasgow, is open daily and holds a large collection of books.', False),
        'historical-scope-moved': ('Leighton Library is now located in Glasgow and is open daily to the public.', False),
        'historical-scope-pronoun': ('The library is open daily. It has moved to Perth and holds a collection of books.', False),
    }
    for label,(_,verified) in scope_cases.items():
        o,_=run(label,'Leighton Library','Dunblane',True,{'language':'en','facets':{'details':['open','collection']}})
        p=o['documents'][0]['page']
        if verified:
            assert len(p['evidence'])==1 and p['evidence'][0]['scope_anchor']=='Leighton Library in Dunblane', p
        else:
            assert not p['evidence'] and p['unverified_excerpts'] and p['reason']=='locality_unconfirmed', p
            assert o['timings']['first_evidence_ready_ms'] is None
    pair_pages={}
    pairs=json.loads(pathlib.Path(__file__).with_name('fixtures').joinpath('locality-pairs.json').read_text())
    for pair in pairs:
        lang=pair['language']
        if lang=='en':
            query,town,heading,term='Leighton Library','Dunblane','Leighton Library in Dunblane','open'
            filler='The library provides a quiet reading room for researchers and visitors interested in the history of local families and institutions. '
        else:
            query,town,heading,term='La Neomudéjar','Madrid','La Neomudéjar en Madrid','abre'
            filler='El museo conserva documentos de valor histórico y ofrece un espacio de estudio para investigadores y estudiantes de historia del arte. '
        for kind in ('valid','invalid'):
            label='historical-pair-'+lang+'-'+pair['key']+'-'+kind
            pair_pages[label]=('<html><title>'+query+'</title><article><h1>'+heading+'</h1><p>'+
                               html.escape(pair[kind])+'</p><p>'+filler*4+'</p>'
                               '<p>Information about the programme is available on request from our team.</p></article></html>')
            o,_=run(label,query,town,True,{'language':lang,'facets':{'details':[term]}})
            p=o['documents'][0]['page']
            if kind=='valid':
                assert len(p['evidence'])==1 and p['evidence'][0]['scope_anchor']==heading, p
                assert p['evidence'][0]['excerpt']==pair[kind], p
            else:
                assert not p['evidence'] and p['unverified_excerpts'], p
                assert o['timings']['first_evidence_ready_ms'] is None
    def anchored_quotes(result):
        return [(e['facet'],e['excerpt'],e['scope_anchor']) for e in result['documents'][0]['page']['evidence']]
    for label in ('historical-leighton-notices','historical-leighton-wrapped'):
        notices,_=run(label,'Leighton Library','Dunblane',True,{'facets':leighton['facets'],'language':'en'})
        assert anchored_quotes(notices)==anchored_quotes(leighton_result), notices
    print('ALL OFFLINE ASSERTIONS PASSED',len(rows))
