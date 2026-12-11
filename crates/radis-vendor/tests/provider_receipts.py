"""Execute actual adapter APIs through a loopback CONNECT/TLS stub."""
import socketserver, ssl, socket, threading, subprocess, pathlib, os, json
import tempfile, sys, re
crate = pathlib.Path(__file__).resolve().parent.parent
work = tempfile.TemporaryDirectory(prefix='radis-provider-receipts-')
root = pathlib.Path(work.name)
subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', str(root / 'stub-key.pem'), '-out', str(root / 'stub-cert.pem'), '-subj', '/CN=local.invalid', '-days', '1'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(root / 'stub-cert.pem', root / 'stub-key.pem')
records = []

def read_head(conn):
    data = b''
    while not data.endswith(b'\r\n\r\n'):
        part = conn.recv(1)
        if not part:
            raise EOFError()
        data += part
    return data.decode('latin1')

class Handler(socketserver.BaseRequestHandler):

    def handle(self):
        conn = self.request
        conn.settimeout(10)
        try:
            head = read_head(conn)
            assert head.startswith('CONNECT '), head
            conn.sendall(b'HTTP/1.1 200 Connection Established\r\n\r\n')
            conn = ctx.wrap_socket(conn, server_side=True)
            head = read_head(conn)
            method, path, _ = head.split('\r\n')[0].split(' ')
            size = int(next((line.split(':', 1)[1] for line in head.split('\r\n') if line.lower().startswith('content-length:')), '0'))
            body = b''
            while len(body) < size:
                body += conn.recv(size - len(body))
            records.append({'method': method, 'path': path, 'body_bytes': len(body)})
            status = 200
            truncate = False
            if '/distribution/' in path:
                case = path.split('/distribution/')[1].split('/')[0]
                if method == 'POST' and case == 'CREATEFAIL':
                    status = 403
                    body = b'<Error>denied</Error>'
                elif method == 'POST':
                    status = 201
                    body = f'<Invalidation><Id>ACCEPTED-{case}</Id><Status>InProgress</Status></Invalidation>'.encode()
                elif case == 'POLLERROR':
                    status = 503
                    body = b'poll service temporarily unavailable'
                else:
                    state = 'Completed' if case == 'COMPLETED' else 'InProgress'
                    body = f'<Invalidation><Status>{state}</Status></Invalidation>'.encode()
            elif '/zones/' in path:
                case = path.split('/zones/')[1].split('/')[0]
                if case == 'MALFORMED':
                    body = b'not-json'
                elif case == 'TRUE':
                    body = b'{"success":true,"errors":[],"result":{"id":"CF-RECEIPT"}}'
                else:
                    status = 400 if case == 'HTTPERROR' else 200
                    body = b'{"success":false,"errors":[{"code":1000,"message":"refused"}],"result":null}'
            else:
                status = 503
                body = b'x'
                truncate = True
            conn.sendall(f'HTTP/1.1 {status} Stub\r\nContent-Length: {(999 if truncate else len(body))}\r\nConnection: close\r\n\r\n'.encode() + body)
        except Exception as e:
            records.append({'stub_error': repr(e)})
        finally:
            try:
                conn.close()
            except Exception:
                pass

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
with Server(('127.0.0.1', 0), Handler) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = os.environ.copy()
    env.update({'POSTFIX_PROXY': f'http://127.0.0.1:{server.server_address[1]}', 'POSTFIX_KEY': 'synthetic-key', 'POSTFIX_SECRET': 'synthetic-secret'})
    with (root / 'vendor-probe.log').open('w') as log:
        result = subprocess.run(['cargo', 'test', '--locked', '-p', 'radis-vendor', '--features', 'all', '--test', 'provider_receipts', '--', '--ignored', '--nocapture', '--test-threads=1'], cwd=crate, env=env, stdout=log, stderr=subprocess.STDOUT)
    server.shutdown()
(root / 'vendor-probe-requests.json').write_text(json.dumps(records, indent=2) + '\n')
print('probe cargo exit:', result.returncode)
output = (root / 'vendor-probe.log').read_text()
print(output[-12000:])
if result.returncode:
    sys.exit(result.returncode)
expected_tests = {'cloudfront_receipts_survive_poll_failure', 'cloudflare_response_envelope',
                  'custom_truncated_response_secret'}
# --nocapture may place diagnostics between the test name and "ok". Use the
# summary to prove execution, and the names to prove the intended test binary.
assert re.search(r'test result: ok\. 3 passed; 0 failed; 0 ignored;', output), output
for name in expected_tests:
    assert f'test {name} ...' in output, name
assert not any('stub_error' in record for record in records), records
observed = {(record['method'], record['path']) for record in records}
expected = {('POST', f'/2020-05-31/distribution/{case}/invalidation')
            for case in ('POLLERROR', 'COMPLETED', 'PENDING', 'CREATEFAIL')}
expected |= {('GET', f'/2020-05-31/distribution/{case}/invalidation/ACCEPTED-{case}')
             for case in ('POLLERROR', 'COMPLETED', 'PENDING')}
expected |= {('POST', f'/client/v4/zones/{case}/purge_cache')
             for case in ('FALSE', 'TRUE', 'MALFORMED', 'HTTPERROR')}
expected.add(('POST', '/TRUNCATED?api_key=SYNTHETIC-QUERY-SECRET'))
assert expected <= observed, {'missing_stub_requests': sorted(expected - observed)}
print('verified three executed tests and every provider stub case')
