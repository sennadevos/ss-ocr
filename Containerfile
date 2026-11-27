# Inference side of the PoC. Engine and weights are baked in at build time,
# so the container runs with --network=none: screenshots never leave the machine.
FROM docker.io/library/python:3.14-slim
RUN pip install --no-cache-dir --root-user-action=ignore cactus-compute==4.2.7
RUN python -c "import cactus; cactus.Mirage()"
ENV HF_HUB_OFFLINE=1
COPY infer.py /infer.py
ENTRYPOINT ["python", "/infer.py"]
