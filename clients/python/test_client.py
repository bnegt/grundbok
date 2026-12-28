import email
import email.policy
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

from grundbok_client import GrundbokClient, GrundbokError


class _State:
    status = 201
    response: dict = {"id": 7}
    headers: dict[str, str] = {}
    body: bytes = b""


class _Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _State.headers = {k.lower(): v for k, v in self.headers.items()}
        _State.body = self.rfile.read(length)
        payload = json.dumps(_State.response).encode("utf-8")
        self.send_response(_State.status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, format, *args):
        pass


class UploadReceiptTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = HTTPServer(("127.0.0.1", 0), _Handler)
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def test_upload_sends_actor_and_handles_quotes_and_swedish(self):
        _State.status = 201
        _State.response = {"id": 42}
        client = GrundbokClient(f"http://127.0.0.1:{self.port}", "gb_srv_test", 1)
        res = client.upload_receipt('Kvitto "ÅÄÖ" 2025.pdf', b"%PDF-1.4 test", actor_id=5, actor_name="Åsa")
        self.assertEqual(res, {"id": 42})
        self.assertEqual(_State.headers.get("x-actor-id"), "5")
        self.assertEqual(_State.headers.get("x-actor-name"), "Åsa")

        raw = f"Content-Type: {_State.headers['content-type']}\r\n\r\n".encode("utf-8") + _State.body
        msg = email.message_from_bytes(raw, policy=email.policy.default)
        part = msg.get_payload()[0]
        self.assertEqual(part.get_filename(), 'Kvitto "ÅÄÖ" 2025.pdf')
        self.assertEqual(part.get_payload(decode=True), b"%PDF-1.4 test")

    def test_upload_raises_grundbok_error_on_409(self):
        _State.status = 409
        _State.response = {"fel": "Filen finns redan"}
        client = GrundbokClient(f"http://127.0.0.1:{self.port}", "gb_srv_test", 1)
        with self.assertRaises(GrundbokError) as ctx:
            client.upload_receipt("dubblett.pdf", b"%PDF-1.4", actor_id=1)
        self.assertEqual(ctx.exception.status, 409)
        self.assertEqual(ctx.exception.message, "Filen finns redan")


if __name__ == "__main__":
    unittest.main()
