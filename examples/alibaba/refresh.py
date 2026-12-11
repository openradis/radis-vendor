"""A single-tag call using an operator-configured official Alibaba Cloud CDN client."""
import hashlib
import re
from urllib.parse import urlsplit

from alibabacloud_cdn20180510 import models


def refresh_group(client, configured_origin, event):
    url = urlsplit(configured_origin)
    if (not url.hostname or configured_origin != "https://" + url.hostname
            or len(url.hostname) > 253 or not all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
               for label in url.hostname.split(".")) or event.get("origin") != configured_origin):
        raise ValueError("configure the exact accelerated HTTPS origin")
    tags = event.get("tags")
    if not isinstance(tags, list) or len(tags) != 1 or not isinstance(tags[0], str):
        raise ValueError("the sample accepts one group per operation")
    group = tags[0]
    if not 1 <= len(group) <= 256 or any(not 32 <= ord(ch) <= 126 for ch in group):
        raise ValueError("invalid RADIS group")
    key = "r1" + hashlib.sha256(
        b"radis-provider-key-v1\0" + configured_origin.encode("ascii") + b"\0" + group.encode("ascii")
    ).hexdigest()
    request = models.RefreshObjectCacheByCacheTagRequest(domain_name=url.hostname, cache_tag=key, force=False)
    reply = client.refresh_object_cache_by_cache_tag(request)
    ids = [item.strip() for item in (reply.body.refresh_task_id or "").split(",")]
    if not reply.body.request_id or not all(ids):
        raise ValueError("no usable provider acknowledgment")
    return {"outcome": "accepted", "request_id": reply.body.request_id, "task_ids": ids}
