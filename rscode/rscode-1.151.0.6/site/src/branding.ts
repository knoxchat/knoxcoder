export const archive = "RSCode-branding.zip";

// The page and the static build use the same list. Paths are relative to port/.
export const collections = [
  {
    title: "App Icon and Wallpaper",
    items: [
      {
        name: "App Icon",
        files: [
          ["AppIcon.png", "512 × 512"],
          ["assets/icon.png", "256 × 256"],
          ["AppIcon.ico", "Windows"],
        ],
      },
      { name: "4K Wallpaper", files: [["assets/rscode-wallpaper.png", "3840 × 2160"]] },
    ],
  },
  {
    title: "Repository",
    items: [
      { name: "Social Preview", files: [["assets/social-preview.png", "1280 × 640"]] },
      { name: "README Banner", files: [["assets/readme-banner.png", "2400 × 640"]] },
    ],
  },
  {
    title: "Screenshots",
    items: [
      { name: "Rust Editor", files: [["assets/readme-editor.png", "2368 × 1480"]] },
      { name: "Dark Theme", files: [["assets/screenshot.png", "1600 × 1200"]] },
      { name: "Light Theme", files: [["assets/screenshot-light.png", "1600 × 1200"]] },
    ],
  },
  {
    title: "Installers",
    items: [
      {
        name: "macOS Disk Image",
        files: [
          ["assets/dmg.png", "817 × 522"],
          ["assets/dmg@2x.png", "1634 × 1044"],
        ],
      },
      { name: "Windows Sidebar", files: [["assets/wizard.bmp", "492 × 906"]] },
      { name: "Windows Header", files: [["assets/wizard-small.bmp", "165 × 159"]] },
    ],
  },
  {
    title: "Project Charts",
    items: [
      { name: "Coverage", files: [["assets/coverage.svg", "Vector"]] },
      { name: "Translation", files: [["assets/translation.svg", "Vector"]] },
      { name: "Cost", files: [["assets/cost.svg", "Vector"]] },
    ],
  },
] as const;

export function downloadUrl(path: string) {
  return `/downloads/${path.split("/").pop()}`;
}
