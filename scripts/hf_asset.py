"""Build-time HF transport. Requires huggingface_hub with hf-xet (not shipped to end users)."""
import os
import sys


def download(repo, revision, name, folder, *, public=False):
    import hf_xet  # fail the build rather than silently omitting the Xet dependency
    from huggingface_hub import constants, hf_hub_download

    if constants.HF_HUB_DISABLE_XET:
        raise RuntimeError("Speech Studio builds require hf-xet")
    return hf_hub_download(
        repo, name, revision=revision, local_dir=folder,
        endpoint="https://huggingface.co",
        token=False if public else (os.environ.get("HF_TOKEN") or False),
    )


if __name__ == "__main__":
    revision, name, folder = sys.argv[1:]
    download("amx-community/TinyASR-GGUF", revision, name, folder, public=True)
