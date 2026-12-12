# The prebuilt release binary for this system: nothing to compile, and just
# the binary (put ffmpeg on PATH for videos; PDFs render built in). Linux
# gets the static musl build, so it runs on NixOS as is. `release.json` is
# rewritten by the release workflow after each tag.
{
  lib,
  stdenv,
  fetchurl,
  installShellFiles,
  makeWrapper,
  previewers ? [ ],
}:

let
  release = lib.importJSON ./release.json;
  system = stdenv.hostPlatform.system;
  target =
    {
      x86_64-linux = "x86_64-unknown-linux-musl";
      aarch64-linux = "aarch64-unknown-linux-musl";
      aarch64-darwin = "aarch64-apple-darwin";
      x86_64-darwin = "x86_64-apple-darwin";
    }
    .${system};
  name = "eyo-v${release.version}-${target}";
in
stdenv.mkDerivation {
  pname = "eyo";
  inherit (release) version;

  src = fetchurl {
    url = "https://github.com/bytehunt/eyo/releases/download/v${release.version}/${name}.tar.gz";
    sha256 = release.sha256.${system};
  };

  nativeBuildInputs = [ installShellFiles ] ++ lib.optional (previewers != [ ]) makeWrapper;
  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;

  installPhase = ''
    install -Dm755 eyo $out/bin/eyo
    installShellCompletion --cmd eyo \
      --bash completions/eyo.bash --zsh completions/_eyo --fish completions/eyo.fish
    install -Dm644 ${../skills/eyo/SKILL.md} $out/share/eyo/skills/eyo/SKILL.md
    ${lib.optionalString (
      previewers != [ ]
    ) "wrapProgram $out/bin/eyo --suffix PATH : ${lib.makeBinPath previewers}"}
  '';

  meta = {
    description = "ls with previews for kitty-graphics terminals (prebuilt release)";
    license = lib.licenses.mit;
    mainProgram = "eyo";
    platforms = builtins.attrNames release.sha256;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
