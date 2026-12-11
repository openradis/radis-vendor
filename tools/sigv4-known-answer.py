"""Generate narrow CloudFront SigV4 fixtures using Python's standard library.

Algorithm: https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html
These are independently calculated local vectors, not AWS-published vectors
or live-account verification. Credentials are AWS's public example values.
Run from anywhere; stdout is the fixture JSON. No network or Rust code is used.
"""
import hashlib
import hmac
import json

vectors = []
for method, path, payload in [
    ("POST", "/2020-05-31/distribution/E123/invalidation", "<x/>"),
    ("GET", "/2020-05-31/distribution/E123/invalidation/I456", ""),
]:
    data = dict(method=method, path=path, payload=payload,
                host="cloudfront.amazonaws.com", access_key_id="AKIDEXAMPLE",
                secret_access_key="wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
                region="us-east-1", service="cloudfront", amz_date="20260825T093007Z")
    digest = hashlib.sha256(payload.encode()).hexdigest()
    headers = {"host": data["host"], "x-amz-content-sha256": digest, "x-amz-date": data["amz_date"]}
    names = ";".join(sorted(headers))
    canonical = "\n".join([method, path, "", "".join(f"{k}:{headers[k]}\n" for k in sorted(headers)), names, digest])
    scope_parts = [data["amz_date"][:8], data["region"], data["service"], "aws4_request"]
    scope = "/".join(scope_parts)
    signing_key = ("AWS4" + data["secret_access_key"]).encode()
    for part in scope_parts:
        signing_key = hmac.digest(signing_key, part.encode(), "sha256")
    to_sign = "\n".join(["AWS4-HMAC-SHA256", data["amz_date"], scope, hashlib.sha256(canonical.encode()).hexdigest()])
    signature = hmac.new(signing_key, to_sign.encode(), hashlib.sha256).hexdigest()
    data["expected_authorization"] = f"AWS4-HMAC-SHA256 Credential={data['access_key_id']}/{scope}, SignedHeaders={names}, Signature={signature}"
    data["expected_payload_hash"] = digest
    vectors.append(data)
print(json.dumps(vectors, indent=2))
