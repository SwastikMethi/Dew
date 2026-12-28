"""Convert the pinned Shunya Whisper weights using the installed CTranslate2 runtime."""

import json
import shutil


def convert(source, dest):
    from ctranslate2.converters.utils import fuse_linear
    from ctranslate2.specs.common_spec import LinearSpec
    from ctranslate2.specs.whisper_spec import WhisperSpec
    from safetensors.numpy import load_file
    from tokenizers import Tokenizer

    config = json.loads((source / "config.json").read_bytes())
    generation = json.loads((source / "generation_config.json").read_bytes())
    weights = load_file(str(source / "model.safetensors"))
    spec = WhisperSpec(
        config["encoder_layers"],
        config["encoder_attention_heads"],
        config["decoder_layers"],
        config["decoder_attention_heads"],
    )

    def linear(layer, key):
        layer.weight = weights[key + ".weight"]
        if key + ".bias" in weights:
            layer.bias = weights[key + ".bias"]
        return layer

    def norm(layer, key):
        layer.gamma = weights[key + ".weight"]
        layer.beta = weights[key + ".bias"]

    def attention(layer, key, cross=False):
        norm(layer.layer_norm, key + "_layer_norm")
        qkv = [linear(LinearSpec(), key + "." + part + "_proj") for part in "qkv"]
        if cross:
            fuse_linear(layer.linear[0], qkv[:1])
            fuse_linear(layer.linear[1], qkv[1:])
        else:
            fuse_linear(layer.linear[0], qkv)
        linear(layer.linear[-1], key + ".out_proj")

    linear(spec.encoder.conv1, "model.encoder.conv1")
    linear(spec.encoder.conv2, "model.encoder.conv2")
    spec.decoder.embeddings.weight = spec.decoder.projection.weight = weights["model.decoder.embed_tokens.weight"]
    for side, block in (("model.encoder", spec.encoder), ("model.decoder", spec.decoder)):
        block.position_encodings.encodings = weights[side + ".embed_positions.weight"]
        norm(block.layer_norm, side + ".layer_norm")
        for i, layer in enumerate(block.layer):
            key = f"{side}.layers.{i}"
            attention(layer.self_attention, key + ".self_attn")
            if block is spec.decoder:
                attention(layer.attention, key + ".encoder_attn", cross=True)
            norm(layer.ffn.layer_norm, key + ".final_layer_norm")
            linear(layer.ffn.linear_0, key + ".fc1")
            linear(layer.ffn.linear_1, key + ".fc2")
    tokenizer = Tokenizer.from_file(str(source / "tokenizer.json"))
    spec.register_vocabulary([tokenizer.id_to_token(i) for i in range(config["vocab_size"])])
    spec.config.add_attribute("loader", "WhisperLoader")
    spec.config.suppress_ids = generation["suppress_tokens"]
    spec.config.suppress_ids_begin = generation["begin_suppress_tokens"]
    spec.config.lang_ids = sorted(generation["lang_to_id"].values())
    spec.config.alignment_heads = generation["alignment_heads"]
    spec.validate()
    spec.optimize(quantization="int8_float16")
    dest.mkdir(parents=True)
    spec.save(str(dest))
    for file in ("tokenizer.json", "preprocessor_config.json", "generation_config.json", "README.md"):
        shutil.copyfile(source / file, dest / file)
