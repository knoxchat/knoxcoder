/**
 * Knox hosts. knox.chat and knoxstudio.ai joined knoxos.com on 2027-01-01:
 * the API moved to api.knoxos.com with the same paths and the same `sk-` keys.
 */

/** Origin of the Knox models API. */
export const KNOX_API_ORIGIN = "https://api.knoxos.com";

const KNOX_API_HOSTNAME = "api.knoxos.com";
const LEGACY_KNOX_API_HOSTNAMES = ["api.knoxstudio.ai", "api.knox.chat"];
const KNOX_DOMAINS = ["knoxos.com", "knoxstudio.ai", "knox.chat"];

/** Whether a hostname belongs to Knox, under the current or a former domain. */
export function isKnoxHostname(hostname: string): boolean {
  const host = hostname.toLowerCase();
  return KNOX_DOMAINS.some(
    (domain) => host === domain || host.endsWith(`.${domain}`),
  );
}

/** Whether a URL points at a Knox host, under the current or a former domain. */
export function isKnoxUrl(raw: string | undefined): boolean {
  if (!raw) {
    return false;
  }
  try {
    return isKnoxHostname(new URL(raw).hostname);
  } catch {
    return false;
  }
}

/**
 * Moves an API base saved for a former Knox API host to api.knoxos.com and
 * keeps its path. Any other value, also one that is no URL, is returned as is.
 */
export function migrateLegacyKnoxApiBase<T extends string | undefined>(
  raw: T,
): T | string {
  if (!raw) {
    return raw;
  }
  try {
    const url = new URL(raw);
    if (!LEGACY_KNOX_API_HOSTNAMES.includes(url.hostname.toLowerCase())) {
      return raw;
    }
    url.protocol = "https:";
    url.hostname = KNOX_API_HOSTNAME;
    url.port = "";
    return url.toString();
  } catch {
    return raw;
  }
}
