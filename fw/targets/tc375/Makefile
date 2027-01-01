# Needs the free TriCore GCC (github.com/NoMore201/tricore-gcc-toolchain) on the PATH, and
# Infineon's free drivers (github.com/Infineon/illd_release_tc3x). Say where those are:
#   make ILLD=/path/to/illd_release_tc3x
ILLD ?= illd_release_tc3x
CROSS ?= tricore-elf-
OUT ?= build

SW := $(ILLD)/src/BaseSw
LLD := $(SW)/iLLD/TC3xx/Tricore
EXAMPLE := $(ILLD)/examples/BaseFramework_TC37A
LINK := $(EXAMPLE)/1_ToolEnv/0_Build/1_Config/Config_Tricore_Gcc/Lcf_Gcc_Tricore_Tc.lsl
# Only what this firmware and the chip's startup use. The linker throws out the rest. The
# example's boot mode headers are left out on purpose: writing bad ones can lock the chip,
# and the board has good ones from the factory.
DRIVERS := $(foreach d,Asclin/Std Can/Std Can/Can Cpu/Std Cpu/Irq Cpu/Trap Evadc/Std Evadc/Adc Flash/Std Mtu/Std \
	Pms/Std Port/Std Scu/Std Smu/Std Src/Std Stm/Std,$(wildcard $(LLD)/$(d)/*.c)) \
	$(foreach m,Asclin Can Cpu Evadc Flash Mtu Pms Port Scu Smu Src Stm,$(wildcard $(LLD)/_Impl/Ifx$(m)_cfg.c $(LLD)/_Impl/TC37x/Ifx$(m)_cfg_TC37x.c)) \
	$(foreach m,Asclin Can Evadc Pms Port Scu Smu,$(wildcard $(LLD)/_PinMap/TC37x/Ifx$(m)_PinMap_TC37x_LQFP176.c)) \
	$(wildcard $(SW)/Infra/Ssw/TC3xx/Tricore/*.c) $(SW)/Infra/Platform/Tricore/Compilers/CompilerGcc.c \
	$(EXAMPLE)/0_Src/AppSw/Tricore/Cfg_Ssw/Ifx_Cfg_Ssw.c
OWN := main.cpp capture.cpp probe.cpp

INCLUDE := -I. $(addprefix -isystem ,$(LLD) $(LLD)/Cpu/Std $(LLD)/_PinMap $(LLD)/_PinMap/TC37x $(LLD)/_Impl/TC37x \
	$(LLD)/Scu/Std $(LLD)/Pms/Std $(LLD)/Mtu/Std $(LLD)/Smu/Std $(LLD)/Flash/Std \
	$(SW)/Infra/Sfr/TC37x $(SW)/Infra/Platform $(SW)/Infra/Platform/Tricore/Compilers $(SW)/Infra/Ssw/TC3xx/Tricore \
	$(SW)/Service/CpuGeneric $(EXAMPLE)/0_Src/AppSw/Tricore/Cfg_Ssw)
# strict-volatile-bitfields: registers have to be read and written in whole words.
# SCTB_EMBEDDED: the drivers use their own Ifx__mfcr and Ifx__mtcr. This compiler's header has none.
FLAGS := -mtc162 -DSCTB_EMBEDDED -O2 -g -fno-common -fstrict-volatile-bitfields -ffunction-sections -fdata-sections $(INCLUDE)
OBJECTS := $(OWN:%.cpp=$(OUT)/%.o) $(patsubst $(ILLD)/%.c,$(OUT)/illd/%.o,$(DRIVERS))

all: $(OUT)/tc375.hex
$(OUT)/tc375.hex: $(OUT)/tc375.elf
	$(CROSS)objcopy -O ihex $< $@
	@# Program flash is at 8... and A..., the boot settings at AF. Nothing else belongs in here.
	@if grep -i '^:02000004' $@ | grep -qivE '^:02000004(80|A0)'; then \
		echo "$@ holds more than program flash:"; $(CROSS)objdump -h $<; rm $@; exit 1; fi
	$(CROSS)size $<
$(OUT)/tc375.elf: $(OBJECTS) | driver-check
	$(CROSS)g++ -mtc162 -nocrt0 -T $(LINK) -Wl,--gc-sections -Wl,-n -Wl,-Map=$(OUT)/tc375.map $(OBJECTS) -o $@
$(OUT)/%.o: %.cpp $(wildcard *.h) | driver-check
	@mkdir -p $(@D)
	$(CROSS)g++ $(FLAGS) -std=gnu++14 -Wall -Wextra -fno-exceptions -fno-rtti -fno-threadsafe-statics -c $< -o $@
$(OUT)/illd/%.o: $(ILLD)/%.c Ifx_Cfg.h
	@mkdir -p $(@D)
	$(CROSS)gcc $(FLAGS) -std=gnu99 -w -c $< -o $@
driver-check:
	@test -d "$(LLD)" || { echo "Infineon's drivers are not in '$(ILLD)'. Say where they are: make ILLD=/path"; exit 1; }
clean:
	rm -rf $(OUT)
.PHONY: all clean driver-check
