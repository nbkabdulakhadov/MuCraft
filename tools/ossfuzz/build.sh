#!/bin/bash -eu
# Copyright 2026 Google LLC
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#      http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
#
################################################################################
cd $SRC/mucraft
cargo fuzz build -O
python3 tools/fuzz.py -s $WORK/seeds
for f in fuzz/fuzz_targets/*.rs; do
    t=$(basename $f .rs)
    if [ $t != common ]; then
        cp fuzz/target/x86_64-unknown-linux-gnu/release/$t $OUT/
        [ -z "$(ls $WORK/seeds/$t)" ] || zip -qj $OUT/${t}_seed_corpus.zip $WORK/seeds/$t/*
        printf '[libfuzzer]\nmax_len = 200000\n' > $OUT/$t.options
    fi
done
