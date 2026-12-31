import { describe, expect, it } from "vitest";

import KnoxChat from "./KnoxChat.js";

describe("KnoxChat", () => {
  it("uses api.knoxos.com by default and for a base saved for a former Knox API host, and keeps any other base", () => {
    const apiBase = (configured?: string) =>
      new KnoxChat({
        model: "anthropic/claude-sonnet-5.5",
        apiKey: "sk-test",
        ...(configured ? { apiBase: configured } : {}),
      }).apiBase;

    expect({
      default: apiBase(),
      knoxstudio: apiBase("https://api.knoxstudio.ai/v1/"),
      knoxchat: apiBase("https://api.knox.chat/v1/"),
      local: apiBase("http://localhost:4000/v1/"),
    }).toEqual({
      default: "https://api.knoxos.com/v1/",
      knoxstudio: "https://api.knoxos.com/v1/",
      knoxchat: "https://api.knoxos.com/v1/",
      local: "http://localhost:4000/v1/",
    });
  });
});
