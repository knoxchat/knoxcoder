"""Submit one stable release to Partner Center using GitHub OIDC."""
import json
import os
import re
import tempfile
import uuid
import zipfile
from pathlib import Path
from urllib.parse import urlencode, urlsplit
from urllib.request import Request, urlopen

RESOURCE = "https://manage.devcenter.microsoft.com"


def request(url, method="GET", token=None, data=None, headers=None):
    req = Request(url, method=method, data=data, headers=headers or {})
    if token:
        req.add_unredirected_header("Authorization", "Bearer " + token)
    with urlopen(req, timeout=900) as response:
        return json.loads(response.read() or b"{}")


def authenticate(env):
    tenant = uuid.UUID(env["STORE_TENANT_ID"])
    client = uuid.UUID(env["STORE_CLIENT_ID"])
    url = env["ACTIONS_ID_TOKEN_REQUEST_URL"]
    assertion = request(url + ("&" if "?" in url else "?") +
                        urlencode({"audience": "api://AzureADTokenExchange"}),
                        token=env["ACTIONS_ID_TOKEN_REQUEST_TOKEN"])["value"]
    data = urlencode(dict(client_id=client, grant_type="client_credentials",
                          scope=RESOURCE + "/.default", client_assertion=assertion,
                          client_assertion_type="urn:ietf:params:oauth:client-assertion-type:jwt-bearer"))
    return request(f"https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token",
                   "POST", data=data.encode())["access_token"]


def submit(env, folder, token):
    tag = env["RELEASE_TAG"]
    product = env["STORE_PRODUCT_ID"]
    if not re.fullmatch(r"v[0-9]+(?:\.[0-9]+){2}", tag) or not re.fullmatch("[A-Z0-9]{12}", product):
        raise ValueError("Invalid stable tag or Store ID")
    names = [f"KnoxCoder-{tag[1:]}-{arch}.msix" for arch in ("x64", "arm64")]
    if sorted(folder.glob("*.msix")) != sorted(folder / n for n in names):
        raise ValueError("Expected exactly the x64 and ARM64 packages for this release")
    base = f"{RESOURCE}/v1.0/my/applications/{product}"
    app = request(base, token=token)
    if not env["STORE_IDENTITY_NAME"] or app["packageIdentityName"] != env["STORE_IDENTITY_NAME"] or app["id"] != product:
        raise ValueError("Unexpected Store application")
    if app.get("pendingApplicationSubmission") or not app.get("lastPublishedApplicationSubmission"):
        raise ValueError("Finish the first publication or resolve the pending submission first")

    with tempfile.TemporaryFile() as archive:
        with zipfile.ZipFile(archive, "w") as bundle:
            for name in names:
                bundle.write(folder / name, name)
        size = archive.tell()
        archive.seek(0)
        draft = request(base + "/submissions", "POST", token)
        path = base + "/submissions/" + draft["id"]
        packages = draft["applicationPackages"]
        if not packages or any(not p["fileName"].lower().endswith(".msix") for p in packages):
            raise ValueError("Review unexpected Store package set")
        for package in packages:
            package["fileStatus"] = "PendingDelete"
        packages.extend(dict(fileName=n, fileStatus="PendingUpload") for n in names)
        draft["targetPublishMode"] = "Immediate"
        updated = request(path, "PUT", token, json.dumps(draft).encode(),
                          {"Content-Type": "application/json"})
        url = updated.get("fileUploadUrl") or draft["fileUploadUrl"]
        if urlsplit(url).scheme != "https" or not urlsplit(url).hostname.endswith(".blob.core.windows.net"):
            raise ValueError("Unexpected upload destination")
        request(url, "PUT", data=archive, headers={"x-ms-blob-type": "BlockBlob",
                "x-ms-version": "2021-12-02", "Content-Length": str(size), "Content-Type": "application/zip"})
    request(path + "/commit", "POST", token)


if __name__ == "__main__":
    try:
        submit(os.environ, Path("packages"), authenticate(os.environ))
        print("Submitted both packages. Check certification in Partner Center.")
    except ValueError as error:
        raise SystemExit(str(error)) from None
    except Exception as error:
        # Never log bearer tokens, SAS URLs or response bodies.
        raise SystemExit(f"Submission stopped ({type(error).__name__}, HTTP {getattr(error, 'code', '-')}). Check Partner Center before retrying.") from None
