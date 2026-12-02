"""Local synthetic streaming server. Never represents real model performance."""
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_POST(self):
        if self.path != "/v1/chat/completions":
            self.send_error(404)
            return
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert request['stream'] is True
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Connection', 'close')
        self.end_headers()
        events = [
            {'choices':[{'delta':{'role':'assistant'},'finish_reason':None}]},
            {'choices':[{'delta':{'content':'O'},'finish_reason':None}]},
            {'choices':[{'delta':{'content':'K'},'finish_reason':None}]},
            {'choices':[{'delta':{},'finish_reason':'stop'}]},
            {'choices':[], 'usage':{'prompt_tokens':5,'completion_tokens':2,'prompt_tokens_details':{'cached_tokens':0}}}
        ]
        try:
            for event in events:
                time.sleep(.015)
                wire = ('data: '+json.dumps(event)+'\r\n\r\n').encode()
                self.wfile.write(wire[:7]); self.wfile.flush()
                self.wfile.write(wire[7:]); self.wfile.flush()
            self.wfile.write(b'data: [DONE]\n\n'); self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        self.close_connection = True

if __name__ == '__main__':
    ThreadingHTTPServer(('127.0.0.1',8765), Handler).serve_forever()
