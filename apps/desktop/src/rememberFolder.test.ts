import { describe, expect, it } from "vitest";
import type { FolderName, Storage } from "./types";

// The component module reads <html> through i18n when it loads: a bare stand-in is enough here.
(globalThis as unknown as { document: unknown }).document = { documentElement: {} };
const { exampleFor, KIND_LABEL, rememberedFor, usualNote } = await import("./components/RememberFolder");

const folder = (kind: FolderName["kind"], remembered: string | null, rememberedAvailable = true): FolderName => ({
  kind,
  folder: kind,
  defaultFolder: kind,
  remembered,
  rememberedAvailable,
});
const storage = (folders: FolderName[]): Storage => ({ root: "C:\\Users\\me\\Downloads", defaultRoot: "", isDefault: true, organize: false, folders });

describe("the folder remembered for each kind of file", () => {
  const s = storage([folder("video", "D:\\My Videos"), folder("document", null), folder("archive", "E:\\Archives", false)]);

  it("is the one of that kind only", () => {
    expect(rememberedFor(s, "video")).toEqual({ path: "D:\\My Videos", available: true });
    expect(rememberedFor(s, "document")).toBeNull();
    expect(rememberedFor(s, "program")).toBeNull();
  });

  it("says when it cannot be used right now (the usual folder is used meanwhile)", () => {
    expect(rememberedFor(s, "archive")).toEqual({ path: "E:\\Archives", available: false });
  });

  it("is nothing while the kind or the settings are not known yet", () => {
    expect(rememberedFor(s, null)).toBeNull();
    expect(rememberedFor(null, "video")).toBeNull();
  });

  it("names every kind the app sorts", () => {
    expect(Object.keys(KIND_LABEL).sort()).toEqual(["archive", "audio", "document", "image", "other", "program", "video"]);
  });
});

describe("where a file goes, and why", () => {
  const pictures = { ...folder("image", null), folder: "Images" };
  const s = { ...storage([pictures, folder("video", "D:\\My Videos"), folder("archive", "E:\\Archives", false)]), organize: true };

  it("shows the folder made for the type, the remembered one, or straight in the download folder", () => {
    expect(exampleFor(s, "image", "1.jpg")).toBe("C:\\Users\\me\\Downloads\\Images\\1.jpg");
    expect(exampleFor(s, "video", "2.mp4")).toBe("D:\\My Videos\\2.mp4");
    expect(exampleFor(s, "archive", "a.zip")).toBe("C:\\Users\\me\\Downloads\\archive\\a.zip");
    expect(exampleFor({ ...s, organize: false }, "image", "1.jpg")).toBe("C:\\Users\\me\\Downloads\\1.jpg");
    expect(exampleFor({ ...s, root: "/home/me/Downloads/" }, "image", "1.jpg")).toBe("/home/me/Downloads/Images/1.jpg");
  });

  it("says in the dialogs whether a folder is made", () => {
    expect(usualNote(null, "image", false)).toBeNull();
    expect(usualNote(s, "image", true)).toEqual({ key: "folder.sorted", vars: { folder: "Images" } });
    expect(usualNote(s, null, false)).toEqual({ key: "folder.sortedIn", vars: { root: s.root } });
    expect(usualNote({ ...s, organize: false }, "image", false)).toEqual({ key: "folder.direct", vars: { root: s.root } });
    expect(usualNote({ ...s, organize: false }, "image", true)).toBeNull();
  });
});
