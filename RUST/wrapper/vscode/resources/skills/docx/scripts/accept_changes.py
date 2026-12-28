"""Accept all tracked changes in a DOCX file using LibreOffice.

Requires LibreOffice (soffice) to be installed.
"""

# Modified by Connect Code: works on Windows (temporary folder, soffice location).

import argparse
import logging
import re
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path

from office.soffice import get_soffice_env, soffice_program

logger = logging.getLogger(__name__)

LIBREOFFICE_PROFILE = str(Path(tempfile.gettempdir()) / "libreoffice_docx_profile")
MACRO_DIR = f"{LIBREOFFICE_PROFILE}/user/basic/Standard"
TRACKED = re.compile(rb"<w:(ins|del|moveFrom|moveTo|cellIns|cellDel|cellMerge|\w+Change)[\s/>]")

ACCEPT_CHANGES_MACRO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE script:module PUBLIC "-//OpenOffice.org//DTD OfficeDocument 1.0//EN" "module.dtd">
<script:module xmlns:script="http://openoffice.org/2000/script" script:name="Module1" script:language="StarBasic">
    Sub AcceptAllTrackedChanges()
        Dim document As Object
        Dim dispatcher As Object

        document = ThisComponent.CurrentController.Frame
        dispatcher = createUnoService("com.sun.star.frame.DispatchHelper")

        dispatcher.executeDispatch(document, ".uno:AcceptAllTrackedChanges", "", 0, Array())
        ThisComponent.store()
        ThisComponent.close(True)
    End Sub
</script:module>"""


def accept_changes(
    input_file: str,
    output_file: str,
) -> tuple[None, str]:
    input_path = Path(input_file)
    output_path = Path(output_file)

    if not input_path.exists():
        return None, f"Error: Input file not found: {input_file}"

    if not input_path.suffix.lower() == ".docx":
        return None, f"Error: Input file is not a DOCX file: {input_file}"

    try:
        output_path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(input_path, output_path)
    except Exception as e:
        return None, f"Error: Failed to copy input file to output location: {e}"

    try:
        problem = _setup_libreoffice_macro()
        if problem:
            return None, problem
        program = soffice_program()
    except FileNotFoundError as e:
        return None, f"Error: {e}"

    cmd = [
        program,
        "--headless",
        f"-env:UserInstallation={Path(LIBREOFFICE_PROFILE).as_uri()}",
        "--norestore",
        "vnd.sun.star.script:Standard.Module1.AcceptAllTrackedChanges?language=Basic&location=application",
        str(output_path.absolute()),
    ]

    timed_out = False
    try:
        result = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
            env=get_soffice_env(),
        )
    except subprocess.TimeoutExpired:
        # LibreOffice sometimes stays open after saving; the file says what happened.
        timed_out = True

    if not timed_out and result.returncode != 0:
        return None, f"Error: LibreOffice failed: {result.stderr}"

    # A running LibreOffice can take the request over and exit at once, so check the file.
    left = _tracked_changes(output_path)
    if left:
        why = "timed out" if timed_out else "did not apply them"
        return None, (
            f"Error: tracked changes were NOT accepted (LibreOffice {why}); "
            f"{output_file} still has {left}. Close LibreOffice and run this again."
        )

    return (
        None,
        f"Successfully accepted all tracked changes: {input_file} -> {output_file}",
    )


def _tracked_changes(document: Path) -> str:
    """The tracked changes still in the file, or why it cannot be read; "" if none."""
    try:
        with zipfile.ZipFile(document) as archive:
            if "word/document.xml" not in archive.namelist():
                return "no word/document.xml (not a complete DOCX)"
            found = set()
            for name in archive.namelist():
                if name.startswith("word/") and name.endswith(".xml"):
                    found.update(TRACKED.findall(archive.read(name)))
    except (OSError, zipfile.BadZipFile) as e:
        return f"an unreadable content ({e})"
    return ", ".join(f"<w:{tag.decode()}>" for tag in sorted(found))


def _setup_libreoffice_macro() -> str | None:
    """Puts the macro into the profile; returns the error message if it cannot."""
    macro_dir = Path(MACRO_DIR)
    macro_file = macro_dir / "Module1.xba"

    if macro_file.exists() and "AcceptAllTrackedChanges" in macro_file.read_text():
        return None

    if not macro_dir.exists():
        try:
            subprocess.run(
                [
                    soffice_program(),
                    "--headless",
                    f"-env:UserInstallation={Path(LIBREOFFICE_PROFILE).as_uri()}",
                    "--terminate_after_init",
                ],
                capture_output=True,
                timeout=60,
                check=False,
                env=get_soffice_env(),
            )
        except subprocess.TimeoutExpired:
            return (
                "Error: LibreOffice did not finish its first start within 60 seconds; "
                "no changes were accepted. Run this again."
            )

    try:
        macro_dir.mkdir(parents=True, exist_ok=True)
        macro_file.write_text(ACCEPT_CHANGES_MACRO)
        return None
    except OSError as e:
        logger.warning(f"Failed to setup LibreOffice macro: {e}")
        return f"Error: Failed to setup LibreOffice macro: {e}"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Accept all tracked changes in a DOCX file"
    )
    parser.add_argument("input_file", help="Input DOCX file with tracked changes")
    parser.add_argument(
        "output_file", help="Output DOCX file (clean, no tracked changes)"
    )
    args = parser.parse_args()

    _, message = accept_changes(args.input_file, args.output_file)
    print(message)

    if "Error" in message:
        raise SystemExit(1)
