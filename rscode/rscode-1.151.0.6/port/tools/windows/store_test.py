import json
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import store_submit as store


class StoreTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.env = dict(RELEASE_TAG="v1.2.3.4", STORE_PRODUCT_ID="9ABCDEF12345", STORE_IDENTITY_NAME="Test")
        self.names = ["RSCode-1.2.3.4-x64.msix", "RSCode-1.2.3.4-arm64.msix"]
        for name in self.names:
            (self.folder / name).write_bytes(b"test")
        self.app = dict(id=self.env["STORE_PRODUCT_ID"], packageIdentityName="Test",
                        lastPublishedApplicationSubmission={"id": "1"})

    @patch("store_submit.request")
    def test_submit_pair(self, api):
        url = "https://example.blob.core.windows.net/test"
        draft = dict(id="2", applicationPackages=[dict(fileName="old.msix")],
                     listings={"en-us": {}}, fileUploadUrl=url)

        def upload(path, method, data, headers):
            self.assertEqual((path, method), (url, "PUT"))
            with zipfile.ZipFile(data) as archive:
                self.assertEqual(archive.namelist(), self.names)

        def respond(*args, **kwargs):
            if args[0] == url:
                return upload(*args, **kwargs)
            return next(results)

        results = iter([self.app, draft, {}, {}])
        api.side_effect = respond
        store.submit(self.env, self.folder, "token")
        body = json.loads(api.call_args_list[2].args[3])
        self.assertEqual(body["listings"], {"en-us": {}})
        self.assertEqual([p["fileStatus"] for p in body["applicationPackages"]],
                         ["PendingDelete", "PendingUpload", "PendingUpload"])
        self.assertTrue(api.call_args.args[0].endswith("/submissions/2/commit"))

    @patch("store_submit.request")
    def test_failed_upload_does_not_commit(self, api):
        draft = dict(id="2", applicationPackages=[dict(fileName="old.msix")],
                     fileUploadUrl="https://example.blob.core.windows.net/test")
        api.side_effect = [self.app, draft, {}, TimeoutError()]
        with self.assertRaises(TimeoutError):
            store.submit(self.env, self.folder, "token")
        self.assertEqual(api.call_count, 4)
        self.assertEqual(api.call_args.args[0], draft["fileUploadUrl"])

    @patch("store_submit.request")
    def test_stop_before_creation(self, api):
        for change in (dict(pendingApplicationSubmission={"id": "2"}),
                       dict(lastPublishedApplicationSubmission=None), dict(packageIdentityName="other")):
            api.return_value = {**self.app, **change}
            with self.assertRaises(ValueError):
                store.submit(self.env, self.folder, "token")
            api.assert_called_once()
            api.reset_mock()
        (self.folder / self.names[0]).unlink()
        with self.assertRaises(ValueError):
            store.submit(self.env, self.folder, "token")
        api.assert_not_called()


if __name__ == "__main__":
    unittest.main()
