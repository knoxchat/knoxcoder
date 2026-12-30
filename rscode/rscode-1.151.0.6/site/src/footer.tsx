const repo = "https://github.com/rokartur/rscode";
const links = [
  ["Benchmark", `${repo}#benchmark`],
  ["Coverage", `${repo}#coverage`],
  ["Releases", `${repo}/releases`],
  ["Branding", "/branding/"],
  ["Sponsor RSCode", "/sponsors/"],
  ["Feedback", `${repo}/issues`],
  ["GitHub", repo],
] as const;

export function Footer() {
  return (
    <footer className="mt-[52px] ml-(--indent) text-[13px]/[1.35] tracking-[-0.01em] text-link">
      <nav className="flex flex-wrap gap-5">
        <a href="/" className="hover:text-fg">
          RSCode
        </a>
        {links.map(([name, href]) => (
          <a key={name} href={href} className="transition-colors duration-150 hover:text-fg">
            {name}
          </a>
        ))}
      </nav>
      <p className="mt-3.5 text-xs">
        Not affiliated with Microsoft. Visual Studio Code is a trademark of Microsoft.
      </p>
    </footer>
  );
}
