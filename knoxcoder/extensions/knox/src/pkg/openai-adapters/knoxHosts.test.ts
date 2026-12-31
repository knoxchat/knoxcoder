import { describe, expect, it } from "vitest";

import {
  isKnoxHostname,
  isKnoxUrl,
  migrateLegacyKnoxApiBase,
} from "./knoxHosts.js";

describe("knoxHosts", () => {
  it("recognises knoxos.com and the former domains, and nothing that only resembles them", () => {
    expect(
      [
        "knoxos.com",
        "api.knoxos.com",
        "API.KnoxStudio.ai",
        "knox.chat",
        "api.knox.chat",
        "notknoxos.com",
        "knoxos.com.example.org",
        "openrouter.ai",
      ].map(isKnoxHostname),
    ).toEqual([true, true, true, true, true, false, false, false]);
    expect(
      [
        "https://api.knoxos.com/v1/",
        "https://api.knoxstudio.ai",
        "http://localhost:4000",
        "not a url",
        undefined,
      ].map(isKnoxUrl),
    ).toEqual([true, true, false, false, false]);
  });

  it("moves a former API host to api.knoxos.com with its path, and leaves every other base alone", () => {
    expect(
      [
        "https://api.knoxstudio.ai/v1/",
        "https://api.knox.chat/v1",
        "http://api.knox.chat",
        "https://api.knoxos.com/v1/",
        "https://knoxstudio.ai/keys",
        "http://localhost:4000/v1/",
        "https://openrouter.ai/api/v1/",
        "not a url",
        undefined,
      ].map(migrateLegacyKnoxApiBase),
    ).toEqual([
      "https://api.knoxos.com/v1/",
      "https://api.knoxos.com/v1",
      "https://api.knoxos.com/",
      "https://api.knoxos.com/v1/",
      "https://knoxstudio.ai/keys",
      "http://localhost:4000/v1/",
      "https://openrouter.ai/api/v1/",
      "not a url",
      undefined,
    ]);
  });
});
