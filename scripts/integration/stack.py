#!/usr/bin/env python3
"""Build and run a disposable, loopback-only SBE integration lab."""

import argparse
import hashlib
import os
import secrets
import shlex
import shutil
import subprocess
import tempfile
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
CORE = HERE.parents[1]
RELEASE = "https://github.com/GBSW-System/SubBackEndStarter/releases/download/v0.3.0/sbe-starter-0.3.0.zip"
DIGEST = "f3acfa419a347a83dcd4f471b9edc9602d68b192db969872c3cf40db53cf6efa"
JAR = "sbe-spring-boot-starter-0.3.0.jar"
BASELINE = {
    CORE.name: "78b7989946ca8599a55f49eb840cf1dde0a7fb6e",
    "SLBE": "380bef6c94129a84e0531107df098b0eee3f7c77",
    "SOJ": "30aaef76f87d97c834de661b8561dda8f28611bc",
}


def snapshot(repo, target, paths, baseline):
    # Only inputs needed to build, never a checkout's dotenv, build outputs or credential directories.
    target.mkdir(parents=True, exist_ok=True)
    if baseline:
        archive = subprocess.check_output(
            ["git", "archive", "--format=zip", BASELINE[repo.name], *paths], cwd=repo
        )
        with ZipFile(BytesIO(archive)) as files:
            files.extractall(target)
        if (target / "gradlew").is_file():
            (target / "gradlew").chmod(0o755)
    else:
        names = subprocess.check_output(
            ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *paths], cwd=repo
        )
        for name in names.decode().split("\0"):
            if not name or not (repo / name).is_file():
                continue
            if (repo / name).is_symlink() or Path(name).name.startswith(".env"):
                raise ValueError(f"Unexpected build input in {repo.name}")
            (target / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(repo / name, target / name)


def prepare(lab, mode, baseline, starter, offline):
    java = ["gradlew", "gradle/wrapper", "build.gradle.kts", "settings.gradle.kts", "src/main"]
    projects = [CORE]
    if mode != "core":
        projects += [CORE.parent / "SLBE", CORE.parent / "SOJ"]
        archive = lab / "starter.zip"
        if starter:
            shutil.copyfile(starter, archive)
        else:
            subprocess.run(
                [
                    "curl",
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--proto",
                    "=https",
                    "--retry",
                    "2",
                    "--max-time",
                    "60",
                    "--output",
                    str(archive),
                    RELEASE,
                ],
                check=True,
            )
        if hashlib.sha256(archive.read_bytes()).hexdigest() != DIGEST:
            raise ValueError("Starter v0.3.0 digest mismatch")
        with ZipFile(archive) as files:
            files.extractall(lab / "repository")
        expected = next((lab / "repository").rglob(JAR)).read_bytes()
    for repo in projects:
        dest = lab / repo.name
        snapshot(repo, dest, java + (["contract/proto"] if repo == CORE else []), baseline)
        ref = BASELINE[repo.name] if baseline else "HEAD"
        rev = subprocess.check_output(["git", "rev-parse", "--short", ref], cwd=repo, text=True).strip()
        print(repo.name, rev, "baseline" if baseline else "working tree", flush=True)
        command = ["./gradlew", "--max-workers=3", "--console=plain", "--quiet", "bootJar"]
        if offline:
            command.append("--offline")
        if repo != CORE:
            command.append(f"-PsbeStarterRepository={lab / 'repository'}")
        subprocess.run(command, cwd=dest, check=True)
        (jar,) = [j for j in (dest / "build/libs").glob("*.jar") if not j.name.endswith("-plain.jar")]
        if repo != CORE:
            with ZipFile(jar) as files:
                if files.read("BOOT-INF/lib/" + JAR) != expected:
                    raise ValueError(f"{repo.name} did not package the pinned Starter")
        shutil.copyfile(jar, lab / ("SBackEnd.jar" if repo == CORE else f"{repo.name}.jar"))
    snapshot(
        CORE,
        lab / "rust",
        ["backend-rust/" + p for p in ("Cargo.toml", "Cargo.lock", "build.rs", "src", "migrations")],
        baseline,
    )
    shutil.copytree(lab / CORE.name / "contract", lab / "rust/contract")
    shutil.copyfile(HERE / "Rust.Dockerfile", lab / "rust/Rust.Dockerfile")
    if mode == "judge":
        snapshot(CORE.parent / "SOJ", lab / "worker", ["judge"], baseline)
        (lab / "worker/judge").rename(lab / "judge")


def launch(lab, mode, samples, baseline=False, inspect=False, submissions=1):
    (lab / "password").write_text(secrets.token_hex(32))
    (lab / "password").chmod(0o600)
    project = "sbe_it_" + secrets.token_hex(5)
    command = [
        "docker",
        "compose",
        "--env-file",
        os.devnull,
        "-p",
        project,
        "-f",
        str(CORE / "compose.integration.yaml"),
    ]
    if mode != "core":
        command += ["--profile", mode]
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSE_")}
    env["SBE_LAB"] = str(lab)

    def compose(*args):
        subprocess.run([*command, *args], cwd=lab, env=env, check=True)

    def up(*services):
        compose("up", "-d", "--wait", "--wait-timeout", "120", *services)

    def probe(step):
        variant = "baseline" if baseline else "current"
        compose("exec", "-T", "probe", "python", "probe.py", step, mode, str(samples), variant, str(submissions))

    print("Project", project, flush=True)
    compose("config", "--quiet")
    try:
        compose("build", "--quiet")
        up("probe")
        probe("database")
        up("gateway")
        probe("bootstrap")
        if mode != "core":
            up("slbe", "soj")
            probe("services")
            if mode == "judge":
                up("worker")
        probe("measure")
        if inspect:
            print("Run this in another terminal to query the local APIs:")
            print(
                shlex.join(
                    ["env", f"SBE_LAB={lab}", *command, "exec", "-T", "probe", "python", "probe.py", "inspect"]
                )
            )
            input("Press Enter to remove this project's containers and volumes. ")
    finally:
        compose("down", "--volumes", "--timeout", "10", "--rmi", "local")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("mode", choices=("core", "mock", "judge"))
    cli.add_argument("--baseline", action="store_true", help="Build the three pinned pre-optimization commits")
    cli.add_argument("--starter", type=Path, help="Use an already downloaded v0.3.0 ZIP")
    cli.add_argument("--offline", action="store_true", help="Use Gradle's offline cache")
    cli.add_argument("--inspect", action="store_true", help="Keep the lab up for local API checks until Enter")
    cli.add_argument("--samples", type=int, default=100)
    cli.add_argument("--submissions", type=int, default=1, help="Serial submissions for the real judge (1-30)")
    args = cli.parse_args()
    if not 1 <= args.samples <= 1000:
        cli.error("Choose 1-1000 samples")
    if not 1 <= args.submissions <= 30 or (args.submissions > 1 and args.mode != "judge"):
        cli.error("Choose 1-30 submissions, multiple only in judge mode")
    with tempfile.TemporaryDirectory(prefix="sbe-it-") as temp:
        lab = Path(temp)
        prepare(lab, args.mode, args.baseline, args.starter, args.offline)
        launch(lab, args.mode, args.samples, args.baseline, args.inspect, args.submissions)


if __name__ == "__main__":
    main()
